//! Sprite atlas: decoding + (area-averaged) scaling. No OS calls in here.
//!
//! The atlas is a lossless PNG that lives in the executable's read-only data.
//! It is only decoded when the cat is (re)sized, scaled down to the size actually shown
//! on screen, and then thrown away - so the resident footprint is just the scaled frames.

pub const COLS: usize = 7;
pub const ROWS: usize = 7;
/// 28 walk/sit/play frames + 16 napping frames
pub const FRAME_COUNT: usize = 44;

static ATLAS_PNG: &[u8] = include_bytes!("../assets/atlas.png");
/// 32x32 tray icon, BGRA, straight alpha.
#[allow(dead_code)]
pub static ICON32_BGRA: &[u8] = include_bytes!("../assets/icon32.bgra");

pub struct Sheet {
    /// scaled cell size in pixels
    pub cw: usize,
    pub ch: usize,
    /// premultiplied 0xAARRGGBB, `cw * ch` each
    pub frames: Vec<Vec<u32>>,
}

impl Sheet {
    pub fn load(scale: f32) -> Sheet {
        let mut dec = png::Decoder::new(ATLAS_PNG);
        dec.set_transformations(png::Transformations::EXPAND);
        let mut reader = dec.read_info().expect("atlas header");
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).expect("atlas pixels");
        let (w, h) = (info.width as usize, info.height as usize);
        let bpp = match info.color_type {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            other => panic!("unexpected atlas colour type {:?}", other),
        };
        let (scw, sch) = (w / COLS, h / ROWS);
        let dw = ((scw as f32 * scale).ceil() as usize).max(8);
        let dh = ((sch as f32 * scale).ceil() as usize).max(8);

        let mut frames = Vec::with_capacity(FRAME_COUNT);
        for i in 0..FRAME_COUNT {
            let (c, r) = (i % COLS, i / COLS);
            frames.push(scale_cell(&buf, w, bpp, c * scw, r * sch, scw, sch, dw, dh));
        }
        Sheet { cw: dw, ch: dh, frames }
    }
}

/// Exact area-weighted resample of one cell, in premultiplied space.
#[allow(clippy::too_many_arguments)]
fn scale_cell(
    src: &[u8],
    stride: usize,
    bpp: usize,
    ox: usize,
    oy: usize,
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
) -> Vec<u32> {
    let fx = sw as f32 / dw as f32; // source pixels per dest pixel
    let fy = sh as f32 / dh as f32;
    let mut out = vec![0u32; dw * dh];
    // The horizontal coverage is the same for every row, so work it out once.
    let mut cols = Vec::new(); // (source x, weight)
    let mut ends = Vec::with_capacity(dw); // end of each dest column's run in `cols`
    for dx in 0..dw {
        let x0 = dx as f32 * fx;
        let x1 = ((dx + 1) as f32 * fx).min(sw as f32);
        let mut xx = x0.floor() as usize;
        while (xx as f32) < x1 && xx < sw {
            cols.push((xx, (x1.min(xx as f32 + 1.0) - x0.max(xx as f32)).max(0.0)));
            xx += 1;
        }
        ends.push(cols.len());
    }
    for dy in 0..dh {
        let y0 = dy as f32 * fy;
        let y1 = ((dy + 1) as f32 * fy).min(sh as f32);
        let mut start = 0;
        for (dx, &end) in ends.iter().enumerate() {
            let span = &cols[start..end];
            start = end;
            let (mut sr, mut sg, mut sb, mut sa, mut sw_tot) = (0f32, 0f32, 0f32, 0f32, 0f32);
            let mut yy = y0.floor() as usize;
            while (yy as f32) < y1 && yy < sh {
                let wy = (y1.min(yy as f32 + 1.0) - y0.max(yy as f32)).max(0.0);
                let row = ((oy + yy) * stride + ox) * bpp;
                for &(xx, wx) in span {
                    let wgt = wx * wy;
                    sw_tot += wgt;
                    let p = row + xx * bpp;
                    let a = if bpp == 4 { src[p + 3] } else { 255 };
                    if a == 0 {
                        continue; // most of a cell is empty: nothing to add
                    }
                    let a = a as f32;
                    let aw = a / 255.0 * wgt;
                    sr += src[p] as f32 * aw;
                    sg += src[p + 1] as f32 * aw;
                    sb += src[p + 2] as f32 * aw;
                    sa += a * wgt;
                }
                yy += 1;
            }
            if sw_tot > 0.0 && sa > 0.0 {
                let a = (sa / sw_tot).round().clamp(0.0, 255.0) as u32;
                let r = (sr / sw_tot).round().clamp(0.0, 255.0) as u32;
                let g = (sg / sw_tot).round().clamp(0.0, 255.0) as u32;
                let b = (sb / sw_tot).round().clamp(0.0, 255.0) as u32;
                out[dy * dw + dx] = (a << 24) | (r.min(a) << 16) | (g.min(a) << 8) | b.min(a);
            }
        }
    }
    out
}
