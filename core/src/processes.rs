//! Everything the agents start: their programs, and the commands these run, even those left in the
//! background or detached. Stopping a turn stops all of it, and so does closing Athen.
//!
//! On Linux, each program gets a mark in its environment, which its commands inherit. On Windows, it is in
//! a job, and so are its commands; Windows itself stops them if Athen crashes.
use crate::Result;
use std::io::Read;
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

const MARK: &str = "ATHEN_TURN";

pub struct Processes {
    /// Different each time Athen starts.
    run: String,
    #[cfg(windows)]
    jobs: std::sync::Mutex<std::collections::HashMap<u64, windows::Job>>,
}

impl Processes {
    pub fn new(run: &str) -> Self {
        Self {
            run: run.into(),
            #[cfg(windows)]
            jobs: Default::default(),
        }
    }

    /// Start the program of a turn.
    pub fn start(&self, turn: u64, cmd: &mut Command) -> Result<Child> {
        let child = cmd.env(MARK, format!("{}/{turn}", self.run)).spawn()?;
        #[cfg(windows)]
        {
            let job = windows::Job::with(&child)?;
            let mut jobs = self.jobs.lock().unwrap();
            jobs.retain(|_, job| job.is_used()); // the others have nothing left to stop
            jobs.insert(turn, job);
        }
        Ok(child)
    }

    /// Stop what a turn started.
    pub fn stop(&self, turn: u64) {
        #[cfg(windows)]
        self.jobs.lock().unwrap().remove(&turn);
        #[cfg(target_os = "linux")]
        linux::stop(|mark| mark == format!("{}/{turn}", self.run));
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = turn;
    }

    /// Stop what every turn started, even those that are over.
    pub fn stop_all(&self) {
        #[cfg(windows)]
        self.jobs.lock().unwrap().clear();
        #[cfg(target_os = "linux")]
        linux::stop(|mark| mark.strip_prefix(&self.run).is_some_and(|rest| rest.starts_with('/')));
    }
}

/// What a program says, until it ends. Its pipe alone is not enough to know that: a command left in the
/// background can keep it open for hours.
pub struct Output<'a> {
    chunks: Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    over: &'a dyn Fn() -> bool,
}

impl<'a> Output<'a> {
    /// `over` says if the program has ended.
    pub fn new(mut pipe: impl Read + Send + 'static, over: &'a dyn Fn() -> bool) -> Self {
        let (send, chunks) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(n @ 1..) = pipe.read(&mut buffer) {
                if send.send(buffer[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        Self { chunks, chunk: vec![], over }
    }
}

impl Read for Output<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.chunk.is_empty() {
            let over = (self.over)(); // before the wait: what it said at the very end is still to come
            match self.chunks.recv_timeout(Duration::from_millis(300)) {
                Ok(chunk) => self.chunk = chunk,
                Err(RecvTimeoutError::Timeout) if !over => {}
                Err(_) => return Ok(0),
            }
        }
        let n = buffer.len().min(self.chunk.len());
        buffer[..n].copy_from_slice(&self.chunk[..n]);
        self.chunk.drain(..n);
        Ok(n)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::MARK;

    /// Several times, as a command can start another one in the meantime.
    pub fn stop(ours: impl Fn(&str) -> bool) {
        for _ in 0..20 {
            let found: Vec<_> = marked(&ours).collect();
            if found.is_empty() {
                return;
            }
            for pid in found {
                // SAFETY: a plain system call, on a process that has our mark.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The processes with such a mark. Those that are dead have no environment any more.
    fn marked(ours: &impl Fn(&str) -> bool) -> impl Iterator<Item = i32> {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(move |entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            let all = std::fs::read(entry.path().join("environ")).ok()?;
            let mut values = all.split(|b| *b == 0).filter_map(|v| std::str::from_utf8(v).ok()?.split_once('='));
            values.any(|(name, value)| name == MARK && ours(value)).then_some(pid)
        })
    }
}

#[cfg(windows)]
mod windows {
    use crate::Result;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::JobObjects::*;

    /// When its handle is closed, Windows stops all that is in it.
    pub struct Job(OwnedHandle);

    impl Job {
        pub fn with(child: &Child) -> Result<Self> {
            // SAFETY: the handles are valid, and the structure is the one this call expects.
            unsafe {
                let handle = CreateJobObjectW(null(), null());
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error().into());
                }
                let job = Self(OwnedHandle::from_raw_handle(handle));
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                let kind = JobObjectExtendedLimitInformation;
                if SetInformationJobObject(handle, kind, (&raw const limits).cast(), size) == 0
                    || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                Ok(job)
            }
        }

        /// If something still runs in it.
        pub fn is_used(&self) -> bool {
            // SAFETY: as above.
            unsafe {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
                let size = size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
                let kind = JobObjectBasicAccountingInformation;
                let done =
                    QueryInformationJobObject(self.0.as_raw_handle(), kind, (&raw mut info).cast(), size, null_mut());
                done == 0 || info.ActiveProcesses > 0
            }
        }
    }
}
