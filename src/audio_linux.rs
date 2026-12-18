use crate::config::InputChannelMode;
use crate::dsp::{StereoDownmixer, FRAME, SR};
use crate::logger;
use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::threaded::Mainloop;
use libpulse_binding::operation::State as OpState;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::{
    Direction, FlagSet as StreamFlagSet, PeekResult, State as StreamState, Stream,
};
use libpulse_simple_binding::Simple;
use ringbuf::traits::*;
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const VIRTUAL_SINK_NAME: &str = "clearwave_mic_sink";
const VIRTUAL_SOURCE_NAME: &str = "clearwave_mic";
const VIRTUAL_MIC_DISPLAY: &str = "ClearWave Virtual Mic";

#[derive(Default)]
struct DeviceCatalog {
    /// Display name -> PulseAudio internal source name
    inputs: Vec<(String, String)>,
    /// Display name -> PulseAudio internal sink name
    outputs: Vec<(String, String)>,
    default_source_pa: Option<String>,
    default_sink_pa: Option<String>,
    server_name: String,
    virtual_mic_present: bool,
}

#[derive(Default)]
struct VirtualMicState {
    sink_module_id: Option<u32>,
    source_module_id: Option<u32>,
    owned: bool,
}

static CATALOG: OnceLock<Mutex<DeviceCatalog>> = OnceLock::new();
static VMIC_STATE: OnceLock<Mutex<VirtualMicState>> = OnceLock::new();

fn catalog() -> &'static Mutex<DeviceCatalog> {
    CATALOG.get_or_init(|| Mutex::new(DeviceCatalog::default()))
}

fn vmic_state() -> &'static Mutex<VirtualMicState> {
    VMIC_STATE.get_or_init(|| Mutex::new(VirtualMicState::default()))
}

/// Connects a short-lived PulseAudio/PipeWire-Pulse control context and runs `f`.
fn with_pulse_context<R, F>(f: F) -> Result<R, String>
where
    F: FnOnce(&mut Mainloop, &mut Context) -> Result<R, String>,
{
    let mut mainloop =
        Mainloop::new().ok_or_else(|| "Failed to create PulseAudio mainloop".to_string())?;
    mainloop
        .start()
        .map_err(|e| format!("Failed to start PulseAudio mainloop: {e:?}"))?;

    mainloop.lock();
    let mut context = match Context::new(&mainloop, "ClearWave-Control") {
        Some(c) => c,
        None => {
            mainloop.unlock();
            mainloop.stop();
            return Err("Failed to create PulseAudio context".to_string());
        }
    };

    if let Err(e) = context.connect(None, ContextFlagSet::NOFLAGS, None) {
        mainloop.unlock();
        mainloop.stop();
        return Err(format!("PulseAudio/PipeWire connection failed: {e:?}"));
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match context.get_state() {
            ContextState::Ready => break,
            ContextState::Failed | ContextState::Terminated => {
                context.disconnect();
                mainloop.unlock();
                mainloop.stop();
                return Err("PulseAudio/PipeWire server unavailable".to_string());
            }
            _ => {
                if Instant::now() >= deadline {
                    context.disconnect();
                    mainloop.unlock();
                    mainloop.stop();
                    return Err("Timed out connecting to PulseAudio/PipeWire".to_string());
                }
                mainloop.unlock();
                thread::sleep(Duration::from_millis(10));
                mainloop.lock();
            }
        }
    }

    let result = f(&mut mainloop, &mut context);

    context.disconnect();
    mainloop.unlock();
    mainloop.stop();
    result
}

/// Polls an asynchronous PulseAudio operation until completion or timeout.
fn wait_op<T: ?Sized>(
    mainloop: &mut Mainloop,
    op: &libpulse_binding::operation::Operation<T>,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match op.get_state() {
            OpState::Done => return true,
            OpState::Cancelled => return false,
            OpState::Running => {
                if Instant::now() >= deadline {
                    return false;
                }
                mainloop.unlock();
                thread::sleep(Duration::from_millis(5));
                mainloop.lock();
            }
        }
    }
}

fn query_snapshot(mainloop: &mut Mainloop, ctx: &mut Context) -> Result<DeviceCatalog, String> {
    let introspector = ctx.introspect();

    // 1. Server info (default source/sink + server name)
    let server_info_slot: Arc<Mutex<(Option<String>, Option<String>, String)>> =
        Arc::new(Mutex::new((None, None, String::new())));
    {
        let slot = Arc::clone(&server_info_slot);
        let op = introspector.get_server_info(move |info| {
            if let Ok(mut g) = slot.lock() {
                g.0 = info.default_source_name.as_ref().map(|s| s.to_string());
                g.1 = info.default_sink_name.as_ref().map(|s| s.to_string());
                g.2 = info
                    .server_name
                    .as_ref()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
            }
        });
        let ok1 = wait_op(mainloop, &op, Duration::from_secs(2));
        if !ok1 {
            return Err("PulseAudio get_server_info timed out or failed".to_string());
        }
    }

    // 2. Sources (microphones)
    let raw_sources: Arc<Mutex<Vec<(String, String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let slot = Arc::clone(&raw_sources);
        let op = introspector.get_source_info_list(move |res| {
            if let ListResult::Item(src) = res {
                let name = src
                    .name
                    .as_ref()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let desc = src
                    .description
                    .as_ref()
                    .map(|s| s.to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| name.clone());
                let is_monitor = src.monitor_of_sink.is_some() || name.ends_with(".monitor");
                if let Ok(mut g) = slot.lock() {
                    g.push((name, desc, is_monitor));
                }
            }
        });
        let ok2 = wait_op(mainloop, &op, Duration::from_secs(2));
        if !ok2 {
            return Err("PulseAudio get_source_info_list timed out or failed".to_string());
        }
    }

    // 3. Sinks (outputs + virtual sink)
    let raw_sinks: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let slot = Arc::clone(&raw_sinks);
        let op = introspector.get_sink_info_list(move |res| {
            if let ListResult::Item(sink) = res {
                let name = sink
                    .name
                    .as_ref()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let desc = sink
                    .description
                    .as_ref()
                    .map(|s| s.to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| name.clone());
                if let Ok(mut g) = slot.lock() {
                    g.push((name, desc));
                }
            }
        });
        let ok3 = wait_op(mainloop, &op, Duration::from_secs(2));
        if !ok3 {
            return Err("PulseAudio get_sink_info_list timed out or failed".to_string());
        }
    }

    let (default_source_pa, default_sink_pa, server_name) =
        server_info_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let sources = raw_sources.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let sinks = raw_sinks.lock().unwrap_or_else(|e| e.into_inner()).clone();

    let has_virtual_sink = sinks.iter().any(|(n, _)| n == VIRTUAL_SINK_NAME);
    let has_virtual_source = sources.iter().any(|(n, _, _)| n == VIRTUAL_SOURCE_NAME);

    // Build deduplicated user-friendly inputs (excluding monitors and our own virtual mic)
    let mut inputs = Vec::new();
    let mut in_counts: HashMap<String, usize> = HashMap::new();
    for (pa_name, desc, is_monitor) in sources {
        if is_monitor || pa_name == VIRTUAL_SOURCE_NAME {
            continue;
        }
        let label = dedup_label(&mut in_counts, desc);
        inputs.push((label, pa_name));
    }

    // Build deduplicated user-friendly outputs, surfacing our virtual mic clearly
    let mut outputs = Vec::new();
    let mut out_counts: HashMap<String, usize> = HashMap::new();
    if has_virtual_sink {
        let label = dedup_label(&mut out_counts, VIRTUAL_MIC_DISPLAY.to_string());
        outputs.push((label, VIRTUAL_SINK_NAME.to_string()));
    }
    for (pa_name, desc) in sinks {
        if pa_name == VIRTUAL_SINK_NAME {
            continue;
        }
        let label = dedup_label(&mut out_counts, desc);
        outputs.push((label, pa_name));
    }

    Ok(DeviceCatalog {
        inputs,
        outputs,
        default_source_pa,
        default_sink_pa,
        server_name,
        virtual_mic_present: has_virtual_sink && has_virtual_source,
    })
}

fn dedup_label(counts: &mut HashMap<String, usize>, base: String) -> String {
    let entry = counts.entry(base.clone()).or_insert(0);
    *entry += 1;
    if *entry == 1 {
        base
    } else {
        format!("{base} (#{})", *entry)
    }
}

fn refresh_catalog() {
    match with_pulse_context(query_snapshot) {
        Ok(snap) => {
            if let Ok(mut c) = catalog().lock() {
                *c = snap;
            }
        }
        Err(err) => {
            logger::warn("AUDIO", format!("Failed to query PulseAudio/PipeWire devices: {err}"));
        }
    }
}

/// Unloads any leftover ClearWave modules from an earlier crashed run before creating fresh ones.
fn unload_stale_modules(mainloop: &mut Mainloop, ctx: &mut Context) {
    let introspector = ctx.introspect();
    let stale_ids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let slot = Arc::clone(&stale_ids);
        let op = introspector.get_module_info_list(move |res| {
            if let ListResult::Item(m) = res {
                let arg = m
                    .argument
                    .as_ref()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if arg.contains(VIRTUAL_SINK_NAME) || arg.contains(VIRTUAL_SOURCE_NAME) {
                    if let Ok(mut g) = slot.lock() {
                        g.push(m.index);
                    }
                }
            }
        });
        wait_op(mainloop, &op, Duration::from_secs(2));
    }

    // Unload in reverse order (remap-source first, then null-sink)
    let mut ids = stale_ids.lock().unwrap_or_else(|e| e.into_inner()).clone();
    ids.sort_unstable();
    ids.reverse();
    for id in ids {
        let mut intr = ctx.introspect();
        let op = intr.unload_module(id, |_| {});
        wait_op(mainloop, &op, Duration::from_secs(1));
    }
}

/// Ensures the ClearWave Virtual Microphone (`module-null-sink` + `module-remap-source`)
/// exists in PipeWire (`pipewire-pulse`) or PulseAudio.
pub fn ensure_virtual_device() -> Result<(), String> {
    with_pulse_context(|mainloop, ctx| {
        let snap = query_snapshot(mainloop, ctx)?;
        if !snap.server_name.is_empty() {
            logger::info("AUDIO", format!("Connected to audio server: {}", snap.server_name));
        }

        if snap.virtual_mic_present {
            logger::info(
                "AUDIO",
                format!("Virtual microphone '{VIRTUAL_MIC_DISPLAY}' already active"),
            );
            if let Ok(mut st) = vmic_state().lock() {
                st.owned = true;
            }
            if let Ok(mut c) = catalog().lock() {
                *c = snap;
            }
            return Ok(());
        }

        // Clean any partial/stale ClearWave module before creating a fresh pair
        unload_stale_modules(mainloop, ctx);

        // 1. Load null sink (ClearWave writes denoised audio into this sink)
        let sink_args = format!(
            "sink_name={VIRTUAL_SINK_NAME} rate={SR} sink_properties='device.description=\"ClearWave Virtual Sink\"'"
        );
        let sink_id_slot: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        {
            let mut intr = ctx.introspect();
            let slot = Arc::clone(&sink_id_slot);
            let op = intr.load_module("module-null-sink", &sink_args, move |idx| {
                if idx != u32::MAX {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(idx);
                    }
                }
            });
            wait_op(mainloop, &op, Duration::from_secs(2));
        }
        let sink_mod_id = *sink_id_slot.lock().unwrap_or_else(|e| e.into_inner());
        if sink_mod_id.is_none() {
            return Err("Failed to load module-null-sink in PipeWire/PulseAudio".to_string());
        }

        // Let PipeWire/PulseAudio finish registering the new sink's monitor before remapping it
        mainloop.unlock();
        thread::sleep(Duration::from_millis(50));
        mainloop.lock();

        // 2. Load remap source (apps like Discord / OBS / Chrome see this as a real microphone)
        let src_args = format!(
            "master={VIRTUAL_SINK_NAME}.monitor source_name={VIRTUAL_SOURCE_NAME} source_properties='device.description=\"{VIRTUAL_MIC_DISPLAY}\"'"
        );
        let src_id_slot: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
        {
            let mut intr = ctx.introspect();
            let slot = Arc::clone(&src_id_slot);
            let op = intr.load_module("module-remap-source", &src_args, move |idx| {
                if idx != u32::MAX {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(idx);
                    }
                }
            });
            wait_op(mainloop, &op, Duration::from_secs(2));
        }
        let src_mod_id = *src_id_slot.lock().unwrap_or_else(|e| e.into_inner());
        if src_mod_id.is_none() {
            // Roll back sink module if remap source failed
            if let Some(id) = sink_mod_id {
                let mut intr = ctx.introspect();
                let op = intr.unload_module(id, |_| {});
                wait_op(mainloop, &op, Duration::from_secs(1));
            }
            return Err("Failed to load module-remap-source in PipeWire/PulseAudio".to_string());
        }

        if let Ok(mut st) = vmic_state().lock() {
            st.sink_module_id = sink_mod_id;
            st.source_module_id = src_mod_id;
            st.owned = true;
        }
        logger::info(
            "AUDIO",
            format!(
                "Created virtual microphone '{VIRTUAL_MIC_DISPLAY}' (sink_mod={:?}, src_mod={:?})",
                sink_mod_id, src_mod_id
            ),
        );

        // Give PipeWire/PulseAudio a brief moment to expose the new nodes, then refresh catalog
        mainloop.unlock();
        thread::sleep(Duration::from_millis(80));
        mainloop.lock();

        if let Ok(updated) = query_snapshot(mainloop, ctx) {
            if let Ok(mut c) = catalog().lock() {
                *c = updated;
            }
        }
        Ok(())
    })
}

/// Initializes Linux audio on app startup by creating the virtual microphone automatically.
pub fn init_platform_audio() {
    if let Err(err) = ensure_virtual_device() {
        logger::warn("AUDIO", format!("Auto virtual mic setup failed: {err}"));
        refresh_catalog();
    }
}

/// Unloads virtual microphone modules created by this ClearWave session on clean exit.
pub fn cleanup_platform_audio() {
    let (sink_id, src_id, owned) = match vmic_state().lock() {
        Ok(mut st) => {
            let owned = st.owned;
            st.owned = false;
            (st.sink_module_id.take(), st.source_module_id.take(), owned)
        }
        Err(_) => (None, None, false),
    };
    if sink_id.is_none() && src_id.is_none() && !owned {
        return;
    }
    let _ = with_pulse_context(|mainloop, ctx| {
        if let Some(id) = src_id {
            let mut intr = ctx.introspect();
            let op = intr.unload_module(id, |_| {});
            wait_op(mainloop, &op, Duration::from_secs(1));
        }
        if let Some(id) = sink_id {
            let mut intr = ctx.introspect();
            let op = intr.unload_module(id, |_| {});
            wait_op(mainloop, &op, Duration::from_secs(1));
        }
        if sink_id.is_none() || src_id.is_none() {
            // Also clean up reused modules from an earlier crashed run
            unload_stale_modules(mainloop, ctx);
        }
        logger::info("AUDIO", "Unloaded ClearWave virtual microphone modules");
        Ok(())
    });
}

pub fn audio_server_label() -> String {
    let srv = catalog()
        .lock()
        .map(|c| c.server_name.clone())
        .unwrap_or_default();
    if srv.is_empty() {
        "PipeWire / PulseAudio".to_string()
    } else {
        srv
    }
}

pub fn list_input_devices() -> Vec<String> {
    refresh_catalog();
    catalog()
        .lock()
        .map(|c| c.inputs.iter().map(|(label, _)| label.clone()).collect())
        .unwrap_or_default()
}

pub fn list_output_devices() -> Vec<String> {
    refresh_catalog();
    catalog()
        .lock()
        .map(|c| c.outputs.iter().map(|(label, _)| label.clone()).collect())
        .unwrap_or_default()
}

pub fn default_input_name() -> Option<String> {
    let c = catalog().lock().ok()?;
    if let Some(ref def_pa) = c.default_source_pa {
        if let Some((label, _)) = c.inputs.iter().find(|(_, pa)| pa == def_pa) {
            return Some(label.clone());
        }
    }
    c.inputs.first().map(|(label, _)| label.clone())
}

pub fn default_output_name() -> Option<String> {
    let c = catalog().lock().ok()?;
    if let Some(ref def_pa) = c.default_sink_pa {
        // Never pick our own virtual mic sink as the headphones monitor output!
        if def_pa != VIRTUAL_SINK_NAME {
            if let Some((label, _)) = c.outputs.iter().find(|(_, pa)| pa == def_pa) {
                return Some(label.clone());
            }
        }
    }
    c.outputs
        .iter()
        .find(|(_, pa)| pa != VIRTUAL_SINK_NAME)
        .map(|(label, _)| label.clone())
}

pub fn is_virtual_device_name(name: &str) -> bool {
    name == VIRTUAL_MIC_DISPLAY || name == VIRTUAL_SINK_NAME
}

pub fn has_virtual_cable(outputs: &[String]) -> bool {
    if catalog()
        .lock()
        .map(|c| c.virtual_mic_present)
        .unwrap_or(false)
    {
        return true;
    }
    outputs.iter().any(|n| {
        let l = n.to_lowercase();
        l.contains("clearwave") || l.contains("virtual") || l.contains("null")
    })
}

pub fn find_virtual_cable(outputs: &[String]) -> Option<String> {
    if let Some(exact) = outputs.iter().find(|n| *n == VIRTUAL_MIC_DISPLAY) {
        return Some(exact.clone());
    }
    outputs
        .iter()
        .find(|n| {
            let l = n.to_lowercase();
            l.contains("clearwave") || l.contains("virtual")
        })
        .cloned()
}

fn resolve_input_pa_name(display: &str) -> Option<String> {
    if display.is_empty() {
        return None;
    }
    let c = catalog().lock().ok()?;
    c.inputs
        .iter()
        .find(|(lbl, pa)| lbl == display || pa == display)
        .map(|(_, pa)| pa.clone())
}

fn resolve_output_pa_name(display: &str) -> Option<String> {
    if display.is_empty() {
        return None;
    }
    let c = catalog().lock().ok()?;
    c.outputs
        .iter()
        .find(|(lbl, pa)| lbl == display || pa == display)
        .map(|(_, pa)| pa.clone())
}

// ── Streaming Handles ───────────────────────────────────────────────────────

struct DoneGuard(Arc<AtomicBool>);
impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn join_bounded(done: &AtomicBool, handle: Option<JoinHandle<()>>, timeout: Duration) {
    let Some(h) = handle else {
        return;
    };
    let deadline = Instant::now() + timeout;
    while !done.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            logger::warn(
                "AUDIO",
                "PulseAudio stream thread did not exit in time; detaching to avoid UI hang",
            );
            return;
        }
        thread::sleep(Duration::from_millis(8));
    }
    let _ = h.join();
}

pub struct InputHandle {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for InputHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        join_bounded(&self.done, self.thread.take(), Duration::from_millis(450));
    }
}

pub struct OutputHandle {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for OutputHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        join_bounded(&self.done, self.thread.take(), Duration::from_millis(450));
    }
}

pub struct PlaybackHandle {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for PlaybackHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        join_bounded(&self.done, self.thread.take(), Duration::from_millis(450));
    }
}

pub struct LoopbackHandle {
    stop_tx: Option<mpsc::SyncSender<()>>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for LoopbackHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.try_send(());
        }
        join_bounded(&self.done, self.thread.take(), Duration::from_millis(250));
    }
}

pub fn open_input_stream(
    mic_name: &str,
    ultra_low: bool,
    _low_latency_buf: bool,
    channel_mode: Arc<AtomicU8>,
    stream_err: Arc<AtomicBool>,
) -> Result<(InputHandle, HeapCons<f32>, u32), String> {
    let pa_dev = resolve_input_pa_name(mic_name);
    if !mic_name.is_empty() && pa_dev.is_none() {
        return Err(format!("Input device not found: '{mic_name}'"));
    }
    let rb = HeapRb::<f32>::new(FRAME * 24);
    let (mut in_prod, in_cons) = rb.split();
    let display = mic_name.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let done_bg = Arc::clone(&done);
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let handle = thread::Builder::new()
        .name("clearwave-pa-in".to_string())
        .spawn(move || {
            let _done_guard = DoneGuard(done_bg);
            // Open 2ch when possible so Left/Right/MonoMix channel modes work on stereo/XLR interfaces
            let spec_stereo = Spec {
                format: Format::FLOAT32NE,
                channels: 2,
                rate: SR,
            };
            let spec_mono = Spec {
                format: Format::FLOAT32NE,
                channels: 1,
                rate: SR,
            };
            let frame_bytes_stereo = (FRAME * 2 * std::mem::size_of::<f32>()) as u32;
            let attr_stereo = BufferAttr {
                maxlength: u32::MAX,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: frame_bytes_stereo,
            };
            let frame_bytes_mono = (FRAME * std::mem::size_of::<f32>()) as u32;
            let attr_mono = BufferAttr {
                maxlength: u32::MAX,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: frame_bytes_mono,
            };

            let (simple, ch) = match Simple::new(
                None,
                "ClearWave",
                Direction::Record,
                pa_dev.as_deref(),
                "Microphone Input",
                &spec_stereo,
                None,
                Some(&attr_stereo),
            ) {
                Ok(s) => {
                    if stop_bg.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = init_tx.send(Ok(()));
                    (s, 2usize)
                }
                Err(_) => match Simple::new(
                    None,
                    "ClearWave",
                    Direction::Record,
                    pa_dev.as_deref(),
                    "Microphone Input",
                    &spec_mono,
                    None,
                    Some(&attr_mono),
                ) {
                    Ok(s) => {
                        if stop_bg.load(Ordering::Relaxed) {
                            return;
                        }
                        let _ = init_tx.send(Ok(()));
                        (s, 1usize)
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(format!("Failed to open microphone: {e}")));
                        return;
                    }
                },
            };

            let mut raw_bytes = vec![0u8; FRAME * ch * 4];
            let mut raw_f32 = vec![0.0f32; FRAME * ch];
            let mut mono_out = Vec::<f32>::with_capacity(FRAME);
            let mut downmixer = StereoDownmixer::new();

            while !stop_bg.load(Ordering::Relaxed) {
                if let Err(e) = simple.read(&mut raw_bytes) {
                    if !stop_bg.load(Ordering::Relaxed) {
                        logger::error("AUDIO", format!("Input stream error: {e}"));
                        stream_err.store(true, Ordering::Relaxed);
                    }
                    break;
                }
                for (i, chunk) in raw_bytes.chunks_exact(4).enumerate() {
                    raw_f32[i] = f32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }
                downmixer.set_mode(InputChannelMode::from_u8(channel_mode.load(Ordering::Relaxed)));
                downmixer.downmix_f32(&raw_f32, ch, &mut mono_out);
                let _ = in_prod.push_slice(&mono_out);
            }
        })
        .map_err(|e| format!("Failed to spawn input thread: {e}"))?;

    match init_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => {
            logger::info(
                "AUDIO",
                format!(
                    "Input opened: '{}' ({SR} Hz, F32, mode={})",
                    display,
                    if ultra_low { "Ultra-Low" } else { "Balanced" }
                ),
            );
            Ok((
                InputHandle {
                    stop,
                    done,
                    thread: Some(handle),
                },
                in_cons,
                SR,
            ))
        }
        Ok(Err(e)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            Err("Timed out opening Linux audio input stream".to_string())
        }
    }
}

/// Captures system playback loopback (`<sink>.monitor`) as AEC far-end reference on Linux.
/// Uses the async `libpulse_binding` `Mainloop` + `Context` + `Stream` API so teardown is
/// non-blocking (<5 ms) even when speakers are completely silent.
pub fn open_loopback_stream(
    monitor_name: &str,
    mut far_prod: HeapProd<f32>,
) -> Result<LoopbackHandle, String> {
    let pa_sink = resolve_output_pa_name(monitor_name)
        .ok_or_else(|| format!("Monitor sink not found for AEC: '{monitor_name}'"))?;
    let monitor_src = format!("{pa_sink}.monitor");
    let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
    let done = Arc::new(AtomicBool::new(false));
    let done_bg = Arc::clone(&done);
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let handle = thread::Builder::new()
        .name("clearwave-pa-aec".to_string())
        .spawn(move || {
            let _done_guard = DoneGuard(done_bg);

            let Some(mut mainloop) = Mainloop::new() else {
                let _ = init_tx.send(Err("Failed to create PulseAudio mainloop for AEC".to_string()));
                return;
            };
            if let Err(e) = mainloop.start() {
                let _ = init_tx.send(Err(format!("Failed to start AEC mainloop: {e:?}")));
                return;
            }

            mainloop.lock();
            let mut context = match Context::new(&mainloop, "ClearWave-AEC") {
                Some(c) => c,
                None => {
                    mainloop.unlock();
                    mainloop.stop();
                    let _ = init_tx.send(Err("Failed to create PulseAudio context for AEC".to_string()));
                    return;
                }
            };

            if let Err(e) = context.connect(None, ContextFlagSet::NOFLAGS, None) {
                mainloop.unlock();
                mainloop.stop();
                let _ = init_tx.send(Err(format!("AEC PulseAudio connection failed: {e:?}")));
                return;
            }

            let ctx_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if stop_rx.try_recv().is_ok() {
                    context.disconnect();
                    mainloop.unlock();
                    mainloop.stop();
                    return;
                }
                match context.get_state() {
                    ContextState::Ready => break,
                    ContextState::Failed | ContextState::Terminated => {
                        context.disconnect();
                        mainloop.unlock();
                        mainloop.stop();
                        let _ = init_tx.send(Err("PulseAudio server unavailable for AEC".to_string()));
                        return;
                    }
                    _ => {
                        if Instant::now() >= ctx_deadline {
                            context.disconnect();
                            mainloop.unlock();
                            mainloop.stop();
                            let _ = init_tx.send(Err("Timed out connecting AEC context".to_string()));
                            return;
                        }
                        mainloop.unlock();
                        thread::sleep(Duration::from_millis(5));
                        mainloop.lock();
                    }
                }
            }

            let spec = Spec {
                format: Format::FLOAT32NE,
                channels: 1,
                rate: SR,
            };
            let frame_bytes = (FRAME * std::mem::size_of::<f32>()) as u32;
            let attr = BufferAttr {
                maxlength: u32::MAX,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: frame_bytes,
            };

            let stream = match Stream::new(&mut context, "AEC Reference Loopback", &spec, None) {
                Some(s) => Rc::new(RefCell::new(s)),
                None => {
                    context.disconnect();
                    mainloop.unlock();
                    mainloop.stop();
                    let _ = init_tx.send(Err("Failed to create AEC loopback stream".to_string()));
                    return;
                }
            };

            {
                let stream_cb = Rc::clone(&stream);
                let mut samples = Vec::<f32>::with_capacity(FRAME * 2);
                stream.borrow_mut().set_read_callback(Some(Box::new(move |_nbytes| {
                    if let Ok(mut st) = stream_cb.try_borrow_mut() {
                        loop {
                            let should_discard = match st.peek() {
                                Ok(PeekResult::Data(bytes)) => {
                                    samples.clear();
                                    for chunk in bytes.chunks_exact(4) {
                                        samples.push(f32::from_ne_bytes([
                                            chunk[0], chunk[1], chunk[2], chunk[3],
                                        ]));
                                    }
                                    let _ = far_prod.push_slice(&samples);
                                    true
                                }
                                Ok(PeekResult::Hole(_)) => true,
                                Ok(PeekResult::Empty) | Err(_) => false,
                            };
                            if !should_discard || st.discard().is_err() {
                                break;
                            }
                        }
                    }
                })));
            }

            let conn_res = stream.borrow_mut().connect_record(
                Some(&monitor_src),
                Some(&attr),
                StreamFlagSet::ADJUST_LATENCY,
            );
            if let Err(e) = conn_res {
                stream.borrow_mut().set_read_callback(None);
                drop(stream);
                context.disconnect();
                mainloop.unlock();
                mainloop.stop();
                let _ = init_tx.send(Err(format!("Failed to open AEC loopback: {e:?}")));
                return;
            }

            let st_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if stop_rx.try_recv().is_ok() {
                    stream.borrow_mut().set_read_callback(None);
                    let _ = stream.borrow_mut().disconnect();
                    drop(stream);
                    context.disconnect();
                    mainloop.unlock();
                    mainloop.stop();
                    return;
                }
                let st_state = stream.borrow().get_state();
                match st_state {
                    StreamState::Ready => break,
                    StreamState::Failed | StreamState::Terminated => {
                        stream.borrow_mut().set_read_callback(None);
                        let _ = stream.borrow_mut().disconnect();
                        drop(stream);
                        context.disconnect();
                        mainloop.unlock();
                        mainloop.stop();
                        let _ = init_tx.send(Err("AEC loopback stream failed to connect".to_string()));
                        return;
                    }
                    _ => {
                        if Instant::now() >= st_deadline {
                            stream.borrow_mut().set_read_callback(None);
                            let _ = stream.borrow_mut().disconnect();
                            drop(stream);
                            context.disconnect();
                            mainloop.unlock();
                            mainloop.stop();
                            let _ = init_tx.send(Err("Timed out waiting for AEC loopback stream".to_string()));
                            return;
                        }
                        mainloop.unlock();
                        thread::sleep(Duration::from_millis(5));
                        mainloop.lock();
                    }
                }
            }

            let _ = init_tx.send(Ok(()));
            mainloop.unlock();

            // Sleep with 0% CPU until LoopbackHandle is dropped
            let _ = stop_rx.recv();

            // Instant non-blocking teardown (<5 ms even if monitor source is silent)
            mainloop.lock();
            stream.borrow_mut().set_read_callback(None);
            let _ = stream.borrow_mut().disconnect();
            drop(stream);
            context.disconnect();
            mainloop.unlock();
            mainloop.stop();
        })
        .map_err(|e| format!("Failed to spawn AEC loopback thread: {e}"))?;

    match init_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => {
            logger::info("AUDIO", format!("AEC reference loopback opened: '{monitor_name}'"));
            Ok(LoopbackHandle {
                stop_tx: Some(stop_tx),
                done,
                thread: Some(handle),
            })
        }
        Ok(Err(e)) => {
            let _ = stop_tx.try_send(());
            join_bounded(&done, Some(handle), Duration::from_millis(250));
            Err(e)
        }
        Err(_) => {
            let _ = stop_tx.try_send(());
            join_bounded(&done, Some(handle), Duration::from_millis(250));
            Err("Timed out opening Linux AEC loopback stream".to_string())
        }
    }
}

pub fn open_output_sink(
    name: &str,
    stream_desc: &str,
    prime_blocks: usize,
    _low_latency_buf: bool,
    xrun_counter: Option<Arc<AtomicU32>>,
    stream_err: Option<Arc<AtomicBool>>,
) -> Result<(OutputHandle, HeapProd<f32>, u32), String> {
    let pa_dev = resolve_output_pa_name(name);
    if !name.is_empty() && pa_dev.is_none() {
        return Err(format!("Output device not found: '{name}'"));
    }

    let rb = HeapRb::<f32>::new(FRAME * 14);
    let (prod, mut cons) = rb.split();

    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let done_bg = Arc::clone(&done);
    let desc_owned = stream_desc.to_string();
    let display = name.to_string();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let handle = thread::Builder::new()
        .name("clearwave-pa-out".to_string())
        .spawn(move || {
            let _done_guard = DoneGuard(done_bg);
            let spec = Spec {
                format: Format::FLOAT32NE,
                channels: 1,
                rate: SR,
            };
            let frame_bytes = (FRAME * std::mem::size_of::<f32>()) as u32;
            let blocks = prime_blocks.max(1) as u32;
            let attr = BufferAttr {
                maxlength: frame_bytes * 8,
                tlength: frame_bytes * blocks,
                prebuf: 0,
                minreq: frame_bytes,
                fragsize: u32::MAX,
            };

            let simple = match Simple::new(
                None,
                "ClearWave",
                Direction::Playback,
                pa_dev.as_deref(),
                &desc_owned,
                &spec,
                None,
                Some(&attr),
            ) {
                Ok(s) => {
                    if stop_bg.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = init_tx.send(Ok(()));
                    s
                }
                Err(e) => {
                    let _ = init_tx.send(Err(format!("Failed to open output stream: {e}")));
                    return;
                }
            };

            let prime_samples = FRAME * prime_blocks.max(1);
            let mut primed = false;
            let mut samples = [0.0f32; FRAME];
            let mut raw_bytes = vec![0u8; FRAME * 4];

            while !stop_bg.load(Ordering::Relaxed) {
                if !primed {
                    if cons.occupied_len() >= prime_samples {
                        primed = true;
                    } else {
                        samples.fill(0.0);
                    }
                }
                if primed {
                    let read = cons.pop_slice(&mut samples);
                    if read < FRAME {
                        samples[read..].fill(0.0);
                        primed = false;
                        if let Some(c) = &xrun_counter {
                            c.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                for (i, &s) in samples.iter().enumerate() {
                    let b = s.to_ne_bytes();
                    raw_bytes[i * 4..i * 4 + 4].copy_from_slice(&b);
                }
                if let Err(e) = simple.write(&raw_bytes) {
                    if !stop_bg.load(Ordering::Relaxed) {
                        logger::error("AUDIO", format!("Output stream error: {e}"));
                        if let Some(flag) = &stream_err {
                            flag.store(true, Ordering::Relaxed);
                        }
                    }
                    break;
                }
            }
        })
        .map_err(|e| format!("Failed to spawn output thread: {e}"))?;

    match init_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => {
            logger::info(
                "AUDIO",
                format!(
                    "Output opened: '{}' ({SR} Hz, 1ch, F32, prime={prime_blocks})",
                    display
                ),
            );
            Ok((
                OutputHandle {
                    stop,
                    done,
                    thread: Some(handle),
                },
                prod,
                SR,
            ))
        }
        Ok(Err(e)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            Err("Timed out opening Linux audio output stream".to_string())
        }
    }
}

pub fn open_playback_stream(
    mon_name: &str,
    samples: Vec<f32>,
    gain: f32,
    play_active: Arc<AtomicBool>,
) -> Option<PlaybackHandle> {
    let pa_dev = resolve_output_pa_name(mon_name);
    if !mon_name.is_empty() && pa_dev.is_none() {
        play_active.store(false, Ordering::Relaxed);
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let done_bg = Arc::clone(&done);

    play_active.store(true, Ordering::SeqCst);
    let active_bg = Arc::clone(&play_active);

    let handle = thread::Builder::new()
        .name("clearwave-pa-play".to_string())
        .spawn(move || {
            let _done_guard = DoneGuard(done_bg);
            let spec = Spec {
                format: Format::FLOAT32NE,
                channels: 1,
                rate: SR,
            };
            let Ok(simple) = Simple::new(
                None,
                "ClearWave",
                Direction::Playback,
                pa_dev.as_deref(),
                "Recording Playback",
                &spec,
                None,
                None,
            ) else {
                active_bg.store(false, Ordering::Relaxed);
                return;
            };

            let mut raw_bytes = Vec::with_capacity(FRAME * 4);
            for chunk in samples.chunks(FRAME) {
                if stop_bg.load(Ordering::Relaxed) || !active_bg.load(Ordering::Relaxed) {
                    break;
                }
                raw_bytes.clear();
                for &s in chunk {
                    let v = (s * gain).clamp(-1.0, 1.0);
                    raw_bytes.extend_from_slice(&v.to_ne_bytes());
                }
                if simple.write(&raw_bytes).is_err() {
                    break;
                }
            }
            if !stop_bg.load(Ordering::Relaxed) {
                let _ = simple.drain();
            }
            active_bg.store(false, Ordering::Relaxed);
        })
        .ok()?;

    Some(PlaybackHandle {
        stop,
        done,
        thread: Some(handle),
    })
}
