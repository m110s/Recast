//! Dolby Vision bez dovi_tool-a (Windows): isti posao kao `dovi_tool -m <mode> [--crop]
//! convert --discard`, istom bibliotekom (`dolby_vision`), u toku između dva ffmpeg-a.
//!
//! dovi_tool izlaz otvara kao običan fajl i skraćuje ga — Windows imenovani pipe to odbija,
//! a privremeni fajl bi bio velik kao ceo video izvora (4K remux 50+ GB).

use dolby_vision::rpu::dovi_rpu::DoviRpu;
use std::io::{ErrorKind, Read, Write};

/// HEVC tipovi NAL jedinica koje Dolby Vision dodaje.
const NAL_RPU: u8 = 62;
const NAL_EL: u8 = 63;

/// Početak sledećeg start koda `00 00 01` od `from`.
fn start_code(buf: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 <= buf.len() {
        // Treći bajt odlučuje koliko sme da se preskoči.
        match buf[i + 2] {
            0 => i += 1,
            1 if buf[i] == 0 && buf[i + 1] == 0 => return Some(i),
            _ => i += 3,
        }
    }
    None
}

fn write_nal(nal: &[u8], mode: u8, crop: bool, out: &mut impl Write) -> Result<(), String> {
    // Nule ispred start koda (`00 00 00 01`) nisu deo NAL-a.
    let end = nal.iter().rposition(|b| *b != 0).map_or(0, |p| p + 1);
    let nal = &nal[..end];
    let Some(first) = nal.first() else { return Ok(()) };
    let rpu;
    let data = match (first >> 1) & 0x3f {
        NAL_EL => return Ok(()),
        NAL_RPU => {
            let convert = || -> anyhow::Result<Vec<u8>> {
                let mut r = DoviRpu::parse_unspec62_nalu(nal)?;
                r.convert_with_mode(mode)?;
                if crop {
                    r.crop()?;
                }
                r.write_hevc_unspec62_nalu()
            };
            rpu = convert().map_err(|e| format!("Dolby Vision metadata: {e}"))?;
            &rpu
        }
        _ => nal,
    };
    out.write_all(&[0, 0, 0, 1]).and_then(|()| out.write_all(data)).map_err(|e| {
        // Glavni ffmpeg je pao ili prekinut: njegova greška je prava, ova je posledica.
        if e.kind() == ErrorKind::BrokenPipe { String::new() } else { e.to_string() }
    })
}

/// HEVC Annex B tok: RPU se pretvara (`mode` kao dovi_tool `-m`), sloj za poboljšanje (EL)
/// se izbacuje, sve ostalo prolazi netaknuto.
pub fn convert(mut input: impl Read, output: impl Write, mode: u8, crop: bool) -> Result<(), String> {
    let mut out = std::io::BufWriter::with_capacity(1 << 20, output);
    let mut chunk = vec![0u8; 1 << 20];
    let mut buf: Vec<u8> = Vec::new();
    // Početak tekućeg NAL-a (posle start koda) i dokle je bafer već pretražen.
    let mut nal: Option<usize> = None;
    let mut scanned = 0;
    loop {
        let n = match input.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(at) = start_code(&buf, scanned) {
            if let Some(from) = nal {
                write_nal(&buf[from..at], mode, crop, &mut out)?;
            }
            nal = Some(at + 3);
            scanned = at + 3;
        }
        // Start kod može biti presečen granicom čitanja.
        scanned = scanned.max(buf.len().saturating_sub(2));
        if let Some(from) = nal {
            buf.drain(..from);
            scanned -= from;
            nal = Some(0);
        }
    }
    if let Some(from) = nal {
        write_nal(&buf[from..], mode, crop, &mut out)?;
    }
    out.flush().map_err(|e| if e.kind() == ErrorKind::BrokenPipe { String::new() } else { e.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Čitanje u malim delovima: start kod presečen na granici.
    struct Slow<'a>(&'a [u8], usize);
    impl Read for Slow<'_> {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(self.0.len()).min(b.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn nal_stream() {
        // VPS (32), EL (63), slika (1) — EL nestaje, ostalo isto, svi start kodovi od 4 bajta.
        let src = [&[0, 0, 0, 1, 64, 1, 9, 9][..], &[0, 0, 1, 126, 1, 5, 5, 5], &[0, 0, 0, 1, 2, 1, 7, 0, 0, 3, 1, 8], &[0, 0, 1, 2, 1, 4]].concat();
        let want = [&[0, 0, 0, 1, 64, 1, 9, 9][..], &[0, 0, 0, 1, 2, 1, 7, 0, 0, 3, 1, 8], &[0, 0, 0, 1, 2, 1, 4]].concat();
        for step in 1..src.len() + 1 {
            let mut out = Vec::new();
            convert(Slow(&src, step), &mut out, 2, false).unwrap();
            assert_eq!(out, want, "korak {step}");
        }
        assert!(convert(&[0u8, 0, 1, 124, 1, 1, 2, 3][..], &mut Vec::new(), 2, false).is_err());
    }

    /// Isto što i dovi_tool, bajt po bajt: `cargo test -p recast-core same_as_dovi_tool -- --ignored`
    /// (`RECAST_TEST_DV` = drugi izvor, npr. P7 sa EL-om).
    #[test]
    #[ignore]
    fn same_as_dovi_tool() {
        let src = std::env::var("RECAST_TEST_DV").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/dolby-vision.mkv").into());
        let dir = std::env::temp_dir().join(format!("recast-dovi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (raw, tool) = (dir.join("raw.hevc"), dir.join("tool.hevc"));
        let ok = |c: &mut std::process::Command| assert!(c.output().unwrap().status.success(), "{c:?}");
        ok(crate::tools::command("ffmpeg")
            .args(["-v", "error", "-y", "-i", &src, "-map", "0:v:0", "-c:v", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc"])
            .arg(&raw));
        for (mode, crop) in [(2, true), (2, false), (0, true)] {
            let mut c = crate::tools::command("dovi_tool");
            c.args(["-m", &mode.to_string()]);
            if crop {
                c.arg("--crop");
            }
            ok(c.args(["convert", "--discard"]).arg(&raw).arg("-o").arg(&tool));
            let mut ours = Vec::new();
            convert(std::fs::File::open(&raw).unwrap(), &mut ours, mode, crop).unwrap();
            let theirs = std::fs::read(&tool).unwrap();
            assert!(ours == theirs, "mode {mode} crop {crop}: {} / {} bajtova", ours.len(), theirs.len());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
