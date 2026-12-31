//! Procesi na Linux-u i Windows-u: prioritet, pauza, gašenje sa aplikacijom, izlaz
//! dovi_tool-a, CPU i RAM.

use std::process::{Child, Command};

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix {
    use super::*;

    const IOPRIO_WHO_PROCESS: libc::c_int = 1;

    /// `nice` i I/O prioritet deteta (u `pre_exec`, pre exec-a — niti koje ffmpeg / SVT
    /// naprave posle nasleđuju).
    pub fn with_priority(cmd: &mut Command, nice: i32, (class, level): (i32, i32)) -> &mut Command {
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

    /// Pauza (`SIGSTOP`) ili nastavak (`SIGCONT`) procesa; `false` kad nijedan signal ne prođe.
    pub fn suspend(pids: &[u32], stop: bool) -> bool {
        let sig = if stop { libc::SIGSTOP } else { libc::SIGCONT };
        let mut ok = false;
        for &pid in pids {
            // SAFETY: signal našem detetu (pid je još naš — `wait` nije pozvan dok je u listi).
            ok |= unsafe { libc::kill(pid as libc::pid_t, sig) } == 0;
        }
        ok
    }

    /// Na Linux-u deca bez roditelja nisu problem (Stop / izlaz ih gase sami).
    pub fn adopt(_child: &Child) {}

    /// Model procesora i broj jezgara.
    pub fn cpu() -> (String, Option<usize>) {
        let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let field = |key: &str| {
            cpu.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_once(':')).map(|(_, v)| v.trim().to_string())
        };
        (field("model name").unwrap_or_default(), field("cpu cores").and_then(|c| c.parse().ok()))
    }

    /// RAM u bajtovima: (ukupno, slobodno).
    pub fn memory() -> (u64, u64) {
        let mem = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |key: &str| {
            mem.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024
        };
        (kb("MemTotal:"), kb("MemAvailable:"))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        os::windows::{io::AsRawHandle, process::CommandExt},
        ptr::{null, null_mut},
        sync::OnceLock,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{JobObjects::*, Registry::*, SystemInformation::*, Threading::*},
    };

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    fn class(nice: i32) -> u32 {
        match nice {
            0 => NORMAL_PRIORITY_CLASS,
            1..19 => BELOW_NORMAL_PRIORITY_CLASS,
            _ => IDLE_PRIORITY_CLASS,
        }
    }

    /// Klasa prioriteta procesa prema `nice` (I/O prioritet Windows ne nudi za drugi proces).
    pub fn with_priority(cmd: &mut Command, nice: i32, _io: (i32, i32)) -> &mut Command {
        cmd.creation_flags(crate::tools::CREATE_NO_WINDOW | class(nice))
    }

    /// Radnja nad procesom sa datim pravima; `false` kad se ne može otvoriti ili ne prođe.
    fn with_process(pid: u32, access: u32, f: impl FnOnce(HANDLE) -> bool) -> bool {
        // SAFETY: handle važi do `CloseHandle`.
        unsafe {
            let h = OpenProcess(access, 0, pid);
            if h.is_null() {
                return false;
            }
            let ok = f(h);
            CloseHandle(h);
            ok
        }
    }

    pub fn renice_process(pid: u32, nice: i32, _io: (i32, i32)) -> bool {
        // SAFETY: handle je otvoren sa PROCESS_SET_INFORMATION.
        with_process(pid, PROCESS_SET_INFORMATION, |h| unsafe { SetPriorityClass(h, class(nice)) != 0 })
    }

    /// Pauza ili nastavak svih niti procesa (kao Suspend u Resource Monitor-u).
    pub fn suspend(pids: &[u32], stop: bool) -> bool {
        let mut ok = false;
        for &pid in pids {
            // SAFETY: handle je otvoren sa PROCESS_SUSPEND_RESUME.
            ok |= with_process(pid, PROCESS_SUSPEND_RESUME, |h| unsafe {
                (if stop { NtSuspendProcess(h) } else { NtResumeProcess(h) }) >= 0
            });
        }
        ok
    }

    /// ffmpeg se gasi zajedno sa aplikacijom i kad ona padne ili je ugasi Task Manager
    /// (job objekat sa KILL_ON_JOB_CLOSE).
    pub fn adopt(child: &Child) {
        static JOB: OnceLock<usize> = OnceLock::new();
        let job = *JOB.get_or_init(|| {
            // SAFETY: job ostaje otvoren do kraja aplikacije; struktura je nulirana i ispravne veličine.
            unsafe {
                let job = CreateJobObjectW(null(), null());
                if !job.is_null() {
                    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                }
                job as usize
            }
        });
        if job != 0 {
            // SAFETY: oba handle-a su važeća.
            unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) };
        }
    }

    pub fn cpu() -> (String, Option<usize>) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let mut buf = [0u16; 256];
        let mut size = size_of_val(&buf) as u32;
        // SAFETY: baferi i veličine odgovaraju; string je završen nulom (RRF_RT_REG_SZ).
        let ok = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0").as_ptr(),
                wide("ProcessorNameString").as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        } == 0;
        let name = if ok { String::from_utf16_lossy(&buf).trim_matches(['\0', ' ']).to_string() } else { String::new() };
        (name, cores())
    }

    fn cores() -> Option<usize> {
        let mut size = 0u32;
        // SAFETY: prvi poziv daje veličinu, drugi puni bafer te veličine (poravnat na u64).
        unsafe {
            GetLogicalProcessorInformation(null_mut(), &mut size);
            let item = size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
            let mut buf: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = Vec::with_capacity(size as usize / item + 1);
            if GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut size) == 0 {
                return None;
            }
            buf.set_len(size as usize / item);
            Some(buf.iter().filter(|p| p.Relationship == RelationProcessorCore).count()).filter(|n| *n > 0)
        }
    }

    pub fn memory() -> (u64, u64) {
        // SAFETY: struktura sa popunjenim `dwLength`.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            GlobalMemoryStatusEx(&mut m);
            (m.ullTotalPhys, m.ullAvailPhys)
        }
    }

    /// Imenovani pipe umesto `/dev/stdout`: dovi_tool piše samo u fajl (`-o -` je fajl „-“),
    /// a na Windows-u nema putanje za svoj stdout. Aplikacija je server i čita ovaj kraj.
    pub struct OutputPipe {
        pub path: String,
        handle: usize,
    }

    impl OutputPipe {
        pub fn create() -> std::io::Result<Self> {
            use std::sync::atomic::{AtomicU32, Ordering};
            use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE, Storage::FileSystem::PIPE_ACCESS_INBOUND, System::Pipes::*};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = format!(r"\\.\pipe\recast-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let name: Vec<u16> = path.encode_utf16().chain([0]).collect();
            // SAFETY: ime je završeno nulom; handle zatvara `File` iz `connect` ili `Drop`.
            let h = unsafe {
                CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_INBOUND, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 1 << 20, 1 << 20, 0, null())
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { path, handle: h as usize })
        }

        /// Sačekaj da alat otvori pipe i vrati kraj za čitanje.
        pub fn connect(mut self) -> std::io::Result<std::fs::File> {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::{Foundation::{ERROR_NO_DATA, ERROR_PIPE_CONNECTED}, System::Pipes::ConnectNamedPipe};
            let h = std::mem::take(&mut self.handle);
            // SAFETY: handle je naš i od sada pripada `File`-u.
            let file = unsafe { std::fs::File::from_raw_handle(h as _) };
            // SAFETY: isto, sinhrono povezivanje.
            if unsafe { ConnectNamedPipe(h as HANDLE, null_mut()) } == 0 {
                let e = std::io::Error::last_os_error();
                // Kratak video: alat je već pisao i zatvorio kraj — podaci su i dalje u pipe-u.
                if !matches!(e.raw_os_error().map(|c| c as u32), Some(ERROR_PIPE_CONNECTED | ERROR_NO_DATA)) {
                    return Err(e);
                }
            }
            Ok(file)
        }

        /// Odblokira `connect` kad alat nije ni otvorio pipe (pao pri pokretanju).
        pub fn poke(path: &str) {
            let _ = std::fs::OpenOptions::new().write(true).open(path);
        }
    }

    impl Drop for OutputPipe {
        fn drop(&mut self) {
            if self.handle != 0 {
                // SAFETY: handle nije predat `File`-u.
                unsafe { CloseHandle(self.handle as HANDLE) };
            }
        }
    }
}
