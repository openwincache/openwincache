use std::io;

/// SSD-side storage for the cache (file or dedicated partition, or a virtual device in tests).
/// Offsets/lengths may be arbitrary; production backends use bounce buffers for unbuffered I/O.
pub trait CacheStore: Send + Sync {
    fn capacity_bytes(&self) -> u64;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()>;
    /// Writes multiple disjoint `(offset, data)` runs. Backends backed by overlapped IOCP may
    /// submit runs concurrently for higher sustained throughput.
    fn write_batch(&self, ops: &[(u64, &[u8])]) -> io::Result<()> {
        for &(off, data) in ops {
            self.write_at(off, data)?;
        }
        Ok(())
    }
    fn flush(&self) -> io::Result<()>;
}

/// HDD-side block device (the disk being cached).
pub trait BlockDevice: Send + Sync {
    fn capacity_bytes(&self) -> u64;
    fn sector_size(&self) -> u32;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&self, offset: u64, buf: &[u8]) -> io::Result<()>;
    /// Writes multiple disjoint `(offset, data)` runs. Backends backed by overlapped IOCP may
    /// submit runs concurrently for higher sustained throughput.
    fn write_batch(&self, ops: &[(u64, &[u8])]) -> io::Result<()> {
        for &(off, data) in ops {
            self.write_at(off, data)?;
        }
        Ok(())
    }
    fn flush(&self) -> io::Result<()>;
    fn is_virtual(&self) -> bool;
    /// Stable 64-bit disk identity fingerprint (0 = unspecified/virtual).
    fn disk_fingerprint(&self) -> u64 {
        0
    }
}
