#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Active,
    Bypass,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotMood {
    Idle,
    Speaking,
    Muted,
}

// 16x16 ClearWave Cyan Wave-Drop sprite (idle :| face)
pub const GRID_IDLE: [&str; 16] = [
    "................",
    ".......##.......",
    "......#CC#......",
    ".....#CCCC#.....",
    "....#CWCCCC#....",
    "...#CWCCCCCC#...",
    "..#CCCCCCCCCC#..",
    "..#CC#CCCC#CC#..",
    "..#CC#CCCC#CC#..",
    "..#CCCCCCCCCC#..",
    "..#CC######CC#..",
    "..#CCCCCCCCCC#..",
    "...#CCCCCCCC#...",
    "....##CCCC##....",
    "......####......",
    "................",
];

// Speaking expression (:o happy open mouth)
pub const GRID_SPEAKING: [&str; 16] = [
    "................",
    ".......##.......",
    "......#CC#......",
    ".....#CCCC#.....",
    "....#CWCCCC#....",
    "...#CWCCCCCC#...",
    "..#CCCCCCCCCC#..",
    "..#CC#CCCC#CC#..",
    "..#CC#CCCC#CC#..",
    "..#CCCCCCCCCC#..",
    "..#CCC####CCC#..",
    "..#CCC####CCC#..",
    "...#CCCCCCCC#...",
    "....##CCCC##....",
    "......####......",
    "................",
];

// Muted expression (-_- calm closed eyes)
pub const GRID_MUTED: [&str; 16] = [
    "................",
    ".......##.......",
    "......#CC#......",
    ".....#CCCC#.....",
    "....#CWCCCC#....",
    "...#CWCCCCCC#...",
    "..#CCCCCCCCCC#..",
    "..#CCCCCCCCCC#..",
    "..#C##CCCC##C#..",
    "..#CCCCCCCCCC#..",
    "..#CCCC##CCCC#..",
    "..#CCCCCCCCCC#..",
    "...#CCCCCCCC#...",
    "....##CCCC##....",
    "......####......",
    "................",
];

pub fn grid_for_mood(mood: MascotMood) -> &'static [&'static str; 16] {
    match mood {
        MascotMood::Idle => &GRID_IDLE,
        MascotMood::Speaking => &GRID_SPEAKING,
        MascotMood::Muted => &GRID_MUTED,
    }
}

pub fn pixel_rgba(ch: u8, muted: bool) -> Option<[u8; 4]> {
    match ch {
        b'#' => Some([28, 25, 28, 255]),
        b'C' => {
            if muted {
                Some([110, 145, 160, 255])
            } else {
                Some([34, 211, 238, 255])
            }
        }
        b'W' => {
            if muted {
                Some([165, 190, 200, 255])
            } else {
                Some([186, 244, 255, 255])
            }
        }
        _ => None,
    }
}

/// Generates a crisp nearest-neighbor RGBA icon of the ClearWave Cyan Wave-Drop,
/// optionally overlaid with a green / gold / red status dot for the system tray.
pub fn generate_rgba(size: u32, badge: Option<TrayState>) -> Vec<u8> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let muted = badge == Some(TrayState::Muted);
    let grid = if muted { &GRID_MUTED } else { &GRID_IDLE };
    let s = size as f32;

    for y in 0..size {
        let gy = ((y * 16) / size).min(15) as usize;
        let row = grid[gy].as_bytes();
        for x in 0..size {
            let gx = ((x * 16) / size).min(15) as usize;
            let mut px = pixel_rgba(row[gx], muted).unwrap_or([0, 0, 0, 0]);

            if let Some(st) = badge {
                let fx = (x as f32 + 0.5) / s;
                let fy = (y as f32 + 0.5) / s;
                let dcx = fx - 0.78;
                let dcy = fy - 0.78;
                let dd = (dcx * dcx + dcy * dcy).sqrt() * s;
                let ring_a = (s * 0.22 - dd + 0.5).clamp(0.0, 1.0);
                let dot_a = (s * 0.16 - dd + 0.5).clamp(0.0, 1.0);
                if ring_a > 0.0 {
                    let (mut cr, mut cg, mut cb) = (px[0] as f32, px[1] as f32, px[2] as f32);
                    let mut ca = px[3] as f32 / 255.0;
                    cr = cr * (1.0 - ring_a) + 28.0 * ring_a;
                    cg = cg * (1.0 - ring_a) + 29.0 * ring_a;
                    cb = cb * (1.0 - ring_a) + 34.0 * ring_a;
                    ca = ca.max(ring_a);
                    if dot_a > 0.0 {
                        let (dr, dg, db) = match st {
                            TrayState::Active => (35.0, 165.0, 89.0),
                            TrayState::Bypass => (240.0, 178.0, 50.0),
                            TrayState::Muted => (218.0, 55.0, 60.0),
                        };
                        cr = cr * (1.0 - dot_a) + dr * dot_a;
                        cg = cg * (1.0 - dot_a) + dg * dot_a;
                        cb = cb * (1.0 - dot_a) + db * dot_a;
                        ca = ca.max(dot_a);
                    }
                    px = [
                        cr.clamp(0.0, 255.0) as u8,
                        cg.clamp(0.0, 255.0) as u8,
                        cb.clamp(0.0, 255.0) as u8,
                        (ca * 255.0).clamp(0.0, 255.0) as u8,
                    ];
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }
    rgba
}
