//! Windows IOCP wrapper for overlapped, optionally unbuffered file / device I/O.
//!
//! `IocpFile` opens a handle with `FILE_FLAG_OVERLAPPED`, associates it with a completion port and
//! services completions on dedicated threads. `read_at`/`write_at` are blocking from the caller's
//! point of view but many callers can be in flight concurrently.

use crate::aligned::AlignedBuffer;
use parking_lot::{Condvar, Mutex};
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_CREATION_DISPOSITION,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_OVERLAPPED, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_MODE,
};
use windows::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Copy)]
struct SendHandle(isize);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}
impl SendHandle {
    fn new(h: HANDLE) -> Self {
        SendHandle(h.0 as isize)
    }
    fn get(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

#[repr(C)]
struct Request {
    ov: OVERLAPPED, // must be first
    done: Mutex<Option<Result<usize, i32>>>,
    cv: Condvar,
}

#[derive(Clone, Copy, Debug)]
pub struct OpenOptions {
    pub read: bool,
    pub write: bool,
    pub share: u32,
    pub creation: u32,
    pub no_buffering: bool,
    pub write_through: bool,
    pub delete_on_close: bool,
    pub extra_flags: u32,
}

impl Default for OpenOptions {
    fn default() -> Self {
        OpenOptions {
            read: true,
            write: true,
            share: 0,
            creation: 3, // OPEN_EXISTING
            no_buffering: true,
            write_through: false,
            delete_on_close: false,
            extra_flags: 0,
        }
    }
}

pub struct IocpFile {
    handle: SendHandle,
    port: SendHandle,
    stop: Arc<AtomicBool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    n_threads: usize,
    /// Required alignment for unbuffered I/O (0 = none).
    pub align: usize,
}

impl IocpFile {
    pub fn open(path: &str, opts: OpenOptions, align: usize, threads: usize) -> io::Result<Self> {
        let mut access = 0u32;
        if opts.read {
            access |= 0x8000_0000; // GENERIC_READ
        }
        if opts.write {
            access |= 0x4000_0000; // GENERIC_WRITE
        }
        let mut flags = FILE_FLAG_OVERLAPPED.0 | opts.extra_flags;
        if opts.no_buffering {
            flags |= FILE_FLAG_NO_BUFFERING.0;
        }
        if opts.write_through {
            flags |= FILE_FLAG_WRITE_THROUGH.0;
        }
        if opts.delete_on_close {
            flags |= FILE_FLAG_DELETE_ON_CLOSE.0;
        }
        let w = wide(path);
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                access,
                FILE_SHARE_MODE(opts.share),
                None,
                FILE_CREATION_DISPOSITION(opts.creation),
                FILE_FLAGS_AND_ATTRIBUTES(flags),
                HANDLE::default(),
            )
        }
        .map_err(|e| io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32))?;
        Self::from_handle(h, align, threads)
    }

    pub fn from_handle(h: HANDLE, align: usize, threads: usize) -> io::Result<Self> {
        let port = unsafe { CreateIoCompletionPort(h, HANDLE::default(), 0, threads as u32) }
            .map_err(|e| {
                unsafe {
                    let _ = CloseHandle(h);
                }
                io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32)
            })?;
        let stop = Arc::new(AtomicBool::new(false));
        let mut joins = Vec::new();
        for i in 0..threads.max(1) {
            let p = SendHandle::new(port);
            let stop = stop.clone();
            joins.push(
                std::thread::Builder::new()
                    .name(format!("owc-iocp-{i}"))
                    .spawn(move || completion_loop(p, stop))?,
            );
        }
        Ok(IocpFile {
            handle: SendHandle::new(h),
            port: SendHandle::new(port),
            stop,
            threads: Mutex::new(joins),
            n_threads: threads.max(1),
            align,
        })
    }

    pub fn raw_handle(&self) -> HANDLE {
        self.handle.get()
    }

    fn check_aligned(&self, offset: u64, ptr: *const u8, len: usize) -> io::Result<()> {
        if self.align > 1
            && (offset as usize % self.align != 0 || len % self.align != 0 || ptr as usize % self.align != 0)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unaligned unbuffered I/O"));
        }
        Ok(())
    }

    fn submit(&self, offset: u64, is_write: bool, ptr: *mut u8, len: usize) -> io::Result<usize> {
        let mut req = Request {
            ov: OVERLAPPED::default(),
            done: Mutex::new(None),
            cv: Condvar::new(),
        };
        req.ov.Anonymous.Anonymous.Offset = offset as u32;
        req.ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let ov_ptr: *mut OVERLAPPED = &mut req.ov;
        let r = unsafe {
            if is_write {
                WriteFile(self.handle.get(), Some(std::slice::from_raw_parts(ptr, len)), None, Some(ov_ptr))
            } else {
                ReadFile(self.handle.get(), Some(std::slice::from_raw_parts_mut(ptr, len)), None, Some(ov_ptr))
            }
        };
        match r {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) => return Err(io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32)),
        }
        // wait for completion (posted to the port even for synchronous completion)
        let mut g = req.done.lock();
        while g.is_none() {
            req.cv.wait(&mut g);
        }
        match g.take().unwrap() {
            Ok(n) => Ok(n),
            Err(code) => Err(io::Error::from_raw_os_error(code)),
        }
    }

    /// Raw I/O: caller guarantees alignment when the handle is unbuffered.
    pub fn read_at_raw(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.check_aligned(offset, buf.as_ptr(), buf.len())?;
        let mut done = 0usize;
        while done < buf.len() {
            let n = self.submit(offset + done as u64, false, unsafe { buf.as_mut_ptr().add(done) }, buf.len() - done)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            done += n;
        }
        Ok(())
    }

    pub fn write_at_raw(&self, offset: u64, buf: &[u8]) -> io::Result<()> {
        self.check_aligned(offset, buf.as_ptr(), buf.len())?;
        let mut done = 0usize;
        while done < buf.len() {
            let n = self.submit(offset + done as u64, true, unsafe { buf.as_ptr().add(done) as *mut u8 }, buf.len() - done)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            done += n;
        }
        Ok(())
    }

    pub fn flush(&self) -> io::Result<()> {
        unsafe { FlushFileBuffers(self.handle.get()) }
            .map_err(|e| io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32))
    }
}

fn completion_loop(port: SendHandle, stop: Arc<AtomicBool>) {
    loop {
        let mut bytes = 0u32;
        let mut key = 0usize;
        let mut ov: *mut OVERLAPPED = std::ptr::null_mut();
        let r = unsafe { GetQueuedCompletionStatus(port.get(), &mut bytes, &mut key, &mut ov, 1000) };
        if ov.is_null() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            continue; // timeout
        }
        let req = unsafe { &*(ov as *const Request) };
        let res = match r {
            Ok(()) => Ok(bytes as usize),
            Err(e) => Err((e.code().0 & 0xFFFF) as i32),
        };
        // Hold the lock across `notify_one()` so `submit()` cannot observe `Some(res)`,
        // return, and destroy stack-allocated `req` while `req.cv` is still being notified.
        let mut g = req.done.lock();
        *g = Some(res);
        req.cv.notify_one();
        drop(g);
    }
}

impl Drop for IocpFile {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for _ in 0..self.n_threads {
            unsafe {
                let _ = PostQueuedCompletionStatus(self.port.get(), 0, 0, None);
            }
        }
        for t in self.threads.lock().drain(..) {
            let _ = t.join();
        }
        unsafe {
            let _ = CloseHandle(self.handle.get());
            let _ = CloseHandle(self.port.get());
        }
    }
}

/// Unaligned read/write on top of an unbuffered `IocpFile` using bounce buffers.
/// Unaligned writes are read-modify-write, serialized by `rmw`.
pub struct AlignedIo {
    pub file: IocpFile,
    rmw: Mutex<()>,
    sector: u64,
}

impl AlignedIo {
    pub fn new(file: IocpFile, sector: u64) -> Self {
        AlignedIo { file, rmw: Mutex::new(()), sector: sector.max(1) }
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let s = self.sector;
        let align = self.file.align.max(1);
        // Zero-alloc / zero-copy fast path when offset, length, and buffer address are already aligned.
        if offset % s == 0
            && (buf.len() as u64) % s == 0
            && (buf.as_ptr() as usize) % align == 0
        {
            return self.file.read_at_raw(offset, buf);
        }
        let start = offset / s * s;
        let end = (offset + buf.len() as u64).div_ceil(s) * s;
        let mut bounce = AlignedBuffer::new((end - start) as usize);
        self.file.read_at_raw(start, &mut bounce)?;
        let o = (offset - start) as usize;
        buf.copy_from_slice(&bounce[o..o + buf.len()]);
        Ok(())
    }

    pub fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let s = self.sector;
        let align = self.file.align.max(1);
        // Zero-alloc / zero-copy fast path when offset, length, and buffer address are already aligned.
        if offset % s == 0
            && (buf.len() as u64) % s == 0
            && (buf.as_ptr() as usize) % align == 0
        {
            return self.file.write_at_raw(offset, buf);
        }
        let start = offset / s * s;
        let end = (offset + buf.len() as u64).div_ceil(s) * s;
        let mut bounce = AlignedBuffer::new((end - start) as usize);
        let aligned = start == offset && end == offset + buf.len() as u64;
        let _g = if aligned { None } else { Some(self.rmw.lock()) };
        if !aligned {
            self.file.read_at_raw(start, &mut bounce)?;
        }
        let o = (offset - start) as usize;
        bounce[o..o + buf.len()].copy_from_slice(buf);
        self.file.write_at_raw(start, &bounce)
    }
}

#[allow(dead_code)]
fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() }.0 as i32)
}

#[allow(dead_code)]
fn is_invalid(h: HANDLE) -> bool {
    h == INVALID_HANDLE_VALUE
}
