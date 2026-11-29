//! Formatiranje vrednosti za prikaz i prirodno sortiranje.

use std::cmp::Ordering;

/// ffmpeg za analizu (kadrovi, interlace, šum, probni enkod) radi sa nižim prioritetom
/// (`nice` 10, a nikad iznad prioriteta enkoda iz Preferences): 4 procesa koji dekoduju
/// 4K zauzmu sva jezgra, pa su UI nit i compositor čekali CPU (animacija je seckala pri
/// otvaranju novog videa). Kad je CPU inače slobodan, analiza ne gubi ništa.
pub fn background(cmd: &mut std::process::Command) -> &mut std::process::Command {
    let encode = crate::settings::get().encode_priority;
    let nice = encode.nice().max(10);
    let io = encode.io().max((2, 7));
    with_priority(cmd, nice, io)
}

/// Prioritet enkoda iz Preferences (glavni ffmpeg, DV lanac).
pub fn encode_priority(cmd: &mut std::process::Command) -> &mut std::process::Command {
    let p = crate::settings::get().encode_priority;
    with_priority(cmd, p.nice(), p.io())
}

/// `nice` i I/O prioritet deteta (u `pre_exec`, pre exec-a — niti koje ffmpeg / SVT
/// naprave posle nasleđuju).
fn with_priority(cmd: &mut std::process::Command, nice: i32, (class, level): (i32, i32)) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: setpriority i ioprio_set su sistemski pozivi bez alokacije (async-signal-safe);
    // pozivaju se u detetu posle fork-a.
    unsafe {
        cmd.pre_exec(move || {
            if nice > 0 {
                libc::setpriority(libc::PRIO_PROCESS, 0, nice);
            }
            libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, (class << 13) | level);
            Ok(())
        })
    }
}

const IOPRIO_WHO_PROCESS: libc::c_int = 1;

/// Promena prioriteta procesa koji već radi (sve njegove niti — `nice` je na Linux-u po
/// niti). Niži prioritet uvek prolazi; viši ne (korisnik nema pravo da ga podigne) — tada
/// važi od sledećeg videa. Vraća `false` ako nešto nije prošlo.
pub fn renice_process(pid: u32, nice: i32, (class, level): (i32, i32)) -> bool {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return false };
    let mut ok = true;
    for t in tasks.flatten() {
        let Some(tid) = t.file_name().to_str().and_then(|s| s.parse::<libc::id_t>().ok()) else { continue };
        // SAFETY: obični sistemski pozivi nad tid-om našeg deteta.
        unsafe {
            ok &= libc::setpriority(libc::PRIO_PROCESS, tid, nice) == 0;
            ok &= libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, tid, (class << 13) | level) == 0;
        }
    }
    ok
}

/// Dug blokirajući posao (ffmpeg: kadrovi, interlace, šum, probni enkod) u SOPSTVENOJ niti,
/// ne u deljenom GIO pool-u (`gio::spawn_blocking`): pool se puni sporo kad je zauzet, pa je
/// ffprobe sledećeg videa čekao ~300 ms dok se vade kadrovi prethodnog (2026-11-29).
/// Nit kreće odmah (ne tek kad se future čeka); `Err` = posao je pukao (panic).
pub fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Result<T, ()>> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(f());
    });
    async move { rx.recv().await.map_err(|_| ()) }
}

pub fn format_duration(secs: f64) -> String {
    let total = secs.round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Decimalne jedinice, kao u Nautilusu.
pub fn format_size(bytes: u64) -> String {
    let b = bytes as f64;
    match b {
        b if b >= 1e12 => format!("{:.2} TB", b / 1e12),
        b if b >= 1e9 => format!("{:.2} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
        b if b >= 1e3 => format!("{:.0} kB", b / 1e3),
        _ => format!("{bytes} B"),
    }
}

pub fn format_bitrate(bps: u64) -> String {
    let b = bps as f64;
    if b >= 1e6 {
        format!("{:.2} Mb/s", b / 1e6)
    } else {
        format!("{:.0} kb/s", b / 1e3)
    }
}

/// Ciljni VMAF: „95“ / „95.5“.
pub fn vmaf_label(target: f64) -> String {
    if (target - target.round()).abs() < 0.01 { format!("{target:.0}") } else { format!("{target:.1}") }
}

pub fn format_fps(fps: f64) -> String {
    let s = format!("{fps:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Prirodno poređenje: "E2" < "E10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = take_number(&mut a);
                let nb = take_number(&mut b);
                let ord = na
                    .trim_start_matches('0')
                    .len()
                    .cmp(&nb.trim_start_matches('0').len())
                    .then_with(|| na.trim_start_matches('0').cmp(nb.trim_start_matches('0')));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        s.push(c);
        it.next();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_episodes() {
        let mut v = vec!["S01E10.mkv", "S01E2.mkv", "s01e01.mkv", "S02E01.mkv"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["s01e01.mkv", "S01E2.mkv", "S01E10.mkv", "S02E01.mkv"]);
    }

    #[test]
    fn formats() {
        assert_eq!(format_duration(3731.4), "1:02:11");
        assert_eq!(format_duration(59.6), "1:00");
        assert_eq!(format_fps(24000.0 / 1001.0), "23.976");
        assert_eq!(format_fps(25.0), "25");
        assert_eq!(format_size(21_400_000_000), "21.40 GB");
    }
}
