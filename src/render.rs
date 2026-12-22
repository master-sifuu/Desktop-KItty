//! Tiny software renderer. Draws into a premultiplied-alpha 0xAARRGGBB buffer, which is
//! what both a Windows layered window and an X11 ARGB window want.

use crate::brain::{Kind, Particle};
use crate::sprites::Sheet;

/// Copy one sprite frame into `dst`, bottom-centre aligned.
/// `flip` mirrors around the anchor, `dx` shifts sideways (px), `ysc` squashes/stretches
/// vertically around the feet (used for breathing and purring).
pub fn blit(dst: &mut [u32], dw: usize, dh: usize, sheet: &Sheet, frame: usize, flip: bool, dx: i32, ysc: f32) {
    let (sw, sh) = (sheet.cw, sheet.ch);
    let src = &sheet.frames[frame];
    let ox = (dw as i32 - sw as i32) / 2 + dx;
    let ysc = ysc.clamp(0.5, 2.0);
    let rows = ((sh as f32 * ysc).round() as i32).max(1);
    for r in 0..rows {
        let cy = dh as i32 - 1 - r;
        if cy < 0 {
            break;
        }
        let sy = sh as i32 - 1 - (r as f32 / ysc) as i32;
        if sy < 0 {
            break;
        }
        let srow = &src[sy as usize * sw..(sy as usize + 1) * sw];
        let drow = &mut dst[cy as usize * dw..(cy as usize + 1) * dw];
        for (sx, &p) in srow.iter().enumerate() {
            if p >> 24 == 0 {
                continue;
            }
            let tx = if flip { sw - 1 - sx } else { sx } as i32 + ox;
            if tx >= 0 && (tx as usize) < dw {
                drow[tx as usize] = p;
            }
        }
    }
}

const HEART: [&str; 6] = [".XX.XX.", "XXXXXXX", "XXXXXXX", ".XXXXX.", "..XXX..", "...X..."];
const ZZZ: [&str; 5] = ["XXXXX", "...X.", "..X..", ".X...", "XXXXX"];
const BANG: [&str; 7] = ["XX", "XX", "XX", "XX", "..", "XX", "XX"];

#[inline]
fn over(dst: &mut [u32], dw: usize, dh: usize, x: i32, y: i32, c: (u32, u32, u32), a: u32) {
    if x < 0 || y < 0 || x as usize >= dw || y as usize >= dh || a == 0 {
        return;
    }
    let i = y as usize * dw + x as usize;
    let d = dst[i];
    let ia = 255 - a;
    let oa = a + (d >> 24) * ia / 255;
    let or = c.0 * a / 255 + ((d >> 16) & 255) * ia / 255;
    let og = c.1 * a / 255 + ((d >> 8) & 255) * ia / 255;
    let ob = c.2 * a / 255 + (d & 255) * ia / 255;
    dst[i] = (oa.min(255) << 24) | (or.min(255) << 16) | (og.min(255) << 8) | ob.min(255);
}

fn bitmap(dst: &mut [u32], dw: usize, dh: usize, x: i32, y: i32, bmp: &[&str], m: i32, c: (u32, u32, u32), a: u32) {
    for (ry, row) in bmp.iter().enumerate() {
        for (rx, ch) in row.bytes().enumerate() {
            if ch != b'X' {
                continue;
            }
            for yy in 0..m {
                for xx in 0..m {
                    over(dst, dw, dh, x + rx as i32 * m + xx, y + ry as i32 * m + yy, c, a);
                }
            }
        }
    }
}

/// Draw a floating heart / "z" / "!" with a thin dark outline so it reads on any wallpaper.
/// Particle offsets are relative to the cat's feet: `ox` from the canvas centre, `oy` upwards.
pub fn particle(dst: &mut [u32], dw: usize, dh: usize, p: &Particle, k: f32) {
    let (bmp, col): (&[&str], (u32, u32, u32)) = match p.kind {
        Kind::Heart => (&HEART, (255, 92, 138)),
        Kind::Z => (&ZZZ, (196, 220, 255)),
        Kind::Bang => (&BANG, (255, 208, 70)),
    };
    let m = ((k * 3.2).round() as i32).clamp(2, 6);
    let bh = bmp.len() as i32 * m;
    let bw = bmp[0].len() as i32 * m;
    let f = (p.life / p.max).clamp(0.0, 1.0);
    let a = (if f < 0.4 { f / 0.4 } else { 1.0 } * 255.0) as u32;
    let x = dw as i32 / 2 + p.ox as i32 - bw / 2;
    let y = dh as i32 - 1 - p.oy as i32 - bh;
    let o = (m / 2).max(1);
    for (sx, sy) in [(-o, 0), (o, 0), (0, -o), (0, o), (-o, -o), (o, o), (-o, o), (o, -o)] {
        bitmap(dst, dw, dh, x + sx, y + sy, bmp, m, (28, 24, 44), a * 7 / 10);
    }
    bitmap(dst, dw, dh, x, y, bmp, m, col, a);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{Kind, Particle};

    /// Writes preview.png to the temp folder: a few poses at 0.5 scale, normal + flipped, with particles.
    #[test]
    fn preview() {
        let k = 0.5;
        let sheet = Sheet::load(k);
        let (w, h) = (sheet.cw, (sheet.ch as f32 * 1.5) as usize);
        let poses = [(14, false), (28, false), (32, false), (34, false), (35, false), (40, false)];
        let (tw, th) = (w * poses.len(), h);
        let mut out = vec![0xFF8CA0FFu32; tw * th];
        for (i, &(f, flip)) in poses.iter().enumerate() {
            let mut buf = vec![0u32; w * h];
            blit(&mut buf, w, h, &sheet, f, flip, 0, 1.0);
            if i == 0 {
                for kind in [Kind::Heart, Kind::Z, Kind::Bang] {
                    let ox = match kind {
                        Kind::Heart => -10.0,
                        Kind::Z => 14.0,
                        _ => 30.0,
                    };
                    let p = Particle::test(kind, ox, 100.0);
                    particle(&mut buf, w, h, &p, k);
                }
            }
            for y in 0..h {
                for x in 0..w {
                    let s = buf[y * w + x];
                    let a = s >> 24;
                    let d = &mut out[y * tw + i * w + x];
                    let mix = |sh: u32| (((s >> sh) & 255) + ((*d >> sh) & 255) * (255 - a) / 255).min(255);
                    *d = 0xFF000000 | (mix(16) << 16) | (mix(8) << 8) | mix(0);
                }
            }
        }
        let mut bytes = Vec::new();
        for p in &out {
            bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        let f = std::fs::File::create(std::env::temp_dir().join("preview.png")).unwrap();
        let mut enc = png::Encoder::new(f, tw as u32, th as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}
