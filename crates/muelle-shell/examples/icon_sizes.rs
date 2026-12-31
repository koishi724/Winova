//! Writes one icon at several requested sizes, so the quality of the source
//! can be judged without guessing: an icon that only exists at 48 px comes back
//! upscaled and blurry at 160, and no amount of resampling later fixes it.

use std::{env, fs::File, io::Write};

use muelle_shell::icons::{IconImage, load_icon};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

/// 32-bit BGRA bottom-up BMP, which every image viewer reads.
fn write_bmp(path: &str, image: &IconImage) {
    let width = image.width;
    let height = image.height;
    let stride = width * 4;
    let pixels = stride * height;
    let mut out = Vec::with_capacity(54 + pixels as usize);

    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + pixels).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&pixels.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    // BMP rows run bottom-up; `IconImage` is top-down.
    for row in (0..height).rev() {
        let start = (row * stride) as usize;
        out.extend_from_slice(&image.bgra[start..start + stride as usize]);
    }

    let mut file = File::create(path).expect("no se pudo crear el archivo");
    file.write_all(&out).expect("no se pudo escribir");
}

fn main() {
    // SAFETY: this process makes no other COM calls; the apartment lives as
    // long as the program.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut args = env::args().skip(1);
    let target = args.next().expect("uso: icon_sizes <ruta o AppID> [carpeta]");
    let folder = args.next().unwrap_or_else(|| ".".to_owned());

    for size in [32u32, 48, 96, 128, 160, 256] {
        match load_icon(&target, size) {
            Ok(image) => {
                let path = format!("{folder}/icon-{size}.bmp");
                println!("{size:>3} -> {}x{}", image.width, image.height);
                write_bmp(&path, &image);
            }
            Err(error) => println!("{size:>3} -> error: {error}"),
        }
    }
}
