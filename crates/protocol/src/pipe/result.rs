//! One-way, one-shot pipe that carries the elevated helper's result to the unelevated UI.
//!
//! The elevated side only ever writes: the pipe is created outbound, so an unelevated process has
//! no way to send it anything. The name contains a 128-bit nonce, only one instance exists, and
//! the reader accepts a pipe only if SYSTEM or Administrators own it, which an unelevated process
//! cannot arrange. The result is purely informational; the service already made its decision.

use super::*;
use crate::elevated::is_valid_nonce;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, GENERIC_READ};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, PIPE_ACCESS_OUTBOUND, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};

const MAX_RESULT: usize = 256 * 1024;

/// SYSTEM and Administrators: full access; interactive users: FILE_GENERIC_READ. Administrators
/// own it explicitly, whatever the token's default owner is.
const RESULT_PIPE_SDDL: &str = "O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00120089;;;IU)";

fn result_pipe_name(nonce: &str) -> io::Result<String> {
    if !is_valid_nonce(nonce) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid nonce"));
    }
    Ok(format!(r"\\.\pipe\openwincache-apply-{nonce}"))
}

/// Elevated side.
pub struct ResultWriter(SendHandle);

impl ResultWriter {
    pub fn create(nonce: &str) -> io::Result<Self> {
        Self::create_with(nonce, RESULT_PIPE_SDDL)
    }

    fn create_with(nonce: &str, sddl: &str) -> io::Result<Self> {
        let name = wide(&result_pipe_name(nonce)?);
        let sddl = wide(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(werr)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                0,
                0,
                Some(&sa),
            )
        };
        let err = unsafe { GetLastError() };
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
        if h.is_invalid() {
            return Err(io::Error::from_raw_os_error(err.0 as i32));
        }
        Ok(ResultWriter(SendHandle::new(h)))
    }

    /// Waits for the reader, hands over `payload`, and returns once it was read. Gives up after
    /// `timeout`, so a reader that vanished or stalls cannot keep the elevated process alive.
    pub fn deliver(self, payload: &[u8], timeout: Duration) -> io::Result<()> {
        if payload.len() > MAX_RESULT {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "result too large"));
        }
        let h = self.0.get();
        let deadline = deadline_after(Instant::now(), timeout);
        match client_io(h, deadline, |ov| unsafe { ConnectNamedPipe(h, Some(ov)) }) {
            Ok(_) => {}
            // The reader was faster than us.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32) => {}
            Err(e) => return Err(e),
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        client_write_all(h, deadline, &frame)?;
        // FlushFileBuffers returns when the reader has everything, or never if it stalls: wait for
        // it on a thread that owns the pipe and is abandoned at the deadline.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("owc-result-flush".into()).spawn(move || {
            let _ = tx.send(unsafe { FlushFileBuffers(self.0.get()) }.map_err(werr));
        })?;
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    }
}

impl Drop for ResultWriter {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0.get());
        }
    }
}

/// Unelevated side.
pub struct ResultReader(SendHandle);

impl ResultReader {
    /// `Ok(None)`: the helper has not created the pipe yet.
    pub fn open(nonce: &str) -> io::Result<Option<Self>> {
        Self::open_with(nonce, |owner| owner == LOCAL_SYSTEM_SID || owner == ADMINISTRATORS_SID)
    }

    fn open_with(nonce: &str, trusted: impl Fn(&[u8]) -> bool) -> io::Result<Option<Self>> {
        let name = wide(&result_pipe_name(nonce)?);
        let h = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                // The helper does not need to know who we are.
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                HANDLE::default(),
            )
        };
        let reader = match h {
            Ok(h) => ResultReader(SendHandle::new(h)),
            Err(e) if is_code(&e, ERROR_FILE_NOT_FOUND) => return Ok(None),
            Err(e) => return Err(werr(e)),
        };
        if !pipe_owner_sid(reader.0.get()).is_some_and(|sid| trusted(&sid)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "result pipe was not created by the elevated helper",
            ));
        }
        Ok(Some(reader))
    }

    /// Blocks until the helper reports, exits (`UnexpectedEof`), or `timeout` passes.
    pub fn read(self, timeout: Duration) -> io::Result<Vec<u8>> {
        let deadline = deadline_after(Instant::now(), timeout);
        let mut len = [0u8; 4];
        client_read_exact(self.0.get(), deadline, &mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_RESULT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "result too large"));
        }
        let mut body = vec![0u8; len];
        client_read_exact(self.0.get(), deadline, &mut body)?;
        Ok(body)
    }
}

impl Drop for ResultReader {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0.get());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevated::new_nonce;

    // Tests run with or without elevation, so the object owner is left at the token's default and
    // the reader accepts anyone. Everything else matches production.
    const TEST_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00120089;;;AU)";
    const LONG: Duration = Duration::from_secs(10);

    fn open_any(nonce: &str) -> ResultReader {
        ResultReader::open_with(nonce, |_| true).unwrap().expect("pipe exists")
    }

    #[test]
    fn delivers_a_large_result_to_a_waiting_reader() {
        let nonce = new_nonce().unwrap();
        assert!(ResultReader::open(&nonce).unwrap().is_none());
        let w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        // Connects before the writer is ready to report, like the real UI does.
        let reader = open_any(&nonce);
        let t = std::thread::spawn(move || reader.read(LONG).unwrap());
        let payload = vec![0xA5u8; 200 * 1024];
        w.deliver(&payload, LONG).unwrap();
        assert_eq!(t.join().unwrap(), payload);
    }

    #[test]
    fn name_cannot_be_created_twice() {
        let nonce = new_nonce().unwrap();
        let _w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        assert!(ResultWriter::create_with(&nonce, TEST_SDDL).is_err());
        assert!(ResultWriter::create_with("not-a-nonce", TEST_SDDL).is_err());
    }

    #[test]
    fn clients_cannot_write_to_the_helper() {
        let nonce = new_nonce().unwrap();
        let _w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        let name = result_pipe_name(&nonce).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(name).is_err());
    }

    #[test]
    fn reader_rejects_a_pipe_from_an_untrusted_owner() {
        let nonce = new_nonce().unwrap();
        let _w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        let e = ResultReader::open_with(&nonce, |_| false).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        // The production check refuses a pipe made by an unelevated process of the same user.
        if !is_current_process_elevated() {
            let nonce = new_nonce().unwrap();
            let _w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
            assert!(ResultReader::open(&nonce).is_err());
        }
    }

    #[test]
    fn neither_side_hangs_when_the_other_disappears() {
        let nonce = new_nonce().unwrap();
        let w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        let t0 = Instant::now();
        assert!(w.deliver(b"x", Duration::from_millis(200)).is_err(), "no reader");

        let nonce = new_nonce().unwrap();
        let w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        let _stalled = open_any(&nonce);
        assert!(w.deliver(b"x", Duration::from_millis(200)).is_err(), "reader never reads");

        let nonce = new_nonce().unwrap();
        let w = ResultWriter::create_with(&nonce, TEST_SDDL).unwrap();
        let reader = open_any(&nonce);
        drop(w);
        assert!(reader.read(LONG).is_err(), "helper died");
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn production_descriptor_is_valid() {
        // Setting Administrators as owner needs an elevated token.
        let r = ResultWriter::create(&new_nonce().unwrap());
        assert_eq!(r.is_ok(), is_current_process_elevated(), "{:?}", r.err());
    }
}
