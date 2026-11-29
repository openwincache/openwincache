//! RFC 3720 iSCSI PDU (48-byte BHS + 4-byte padded data segment) framing.

use std::io::{self, Read, Write};

pub const BHS_LEN: usize = 48;
pub const MAX_DATA_SEG: usize = 4 * 1024 * 1024;

// Initiator opcodes
pub const OP_NOP_OUT: u8 = 0x00;
pub const OP_SCSI_CMD: u8 = 0x01;
pub const OP_TMF_REQ: u8 = 0x02;
pub const OP_LOGIN_REQ: u8 = 0x03;
pub const OP_TEXT_REQ: u8 = 0x04;
pub const OP_DATA_OUT: u8 = 0x05;
pub const OP_LOGOUT_REQ: u8 = 0x06;

// Target opcodes
pub const OP_NOP_IN: u8 = 0x20;
pub const OP_SCSI_RESP: u8 = 0x21;
pub const OP_TMF_RESP: u8 = 0x22;
pub const OP_LOGIN_RESP: u8 = 0x23;
pub const OP_TEXT_RESP: u8 = 0x24;
pub const OP_DATA_IN: u8 = 0x25;
pub const OP_LOGOUT_RESP: u8 = 0x26;
pub const OP_R2T: u8 = 0x31;

#[derive(Clone, Debug)]
pub struct Pdu {
    pub bhs: [u8; BHS_LEN],
    pub data: Vec<u8>,
}

impl Default for Pdu {
    fn default() -> Self {
        Pdu { bhs: [0u8; BHS_LEN], data: Vec::new() }
    }
}

impl Pdu {
    pub fn new(opcode: u8) -> Self {
        let mut p = Pdu::default();
        p.bhs[0] = opcode & 0x3F;
        p
    }
    pub fn opcode(&self) -> u8 {
        self.bhs[0] & 0x3F
    }
    pub fn immediate(&self) -> bool {
        (self.bhs[0] & 0x40) != 0
    }
    pub fn set_immediate(&mut self, v: bool) {
        if v { self.bhs[0] |= 0x40 } else { self.bhs[0] &= !0x40 }
    }
    pub fn flags(&self) -> u8 {
        self.bhs[1]
    }
    pub fn set_flags(&mut self, f: u8) {
        self.bhs[1] = f;
    }
    pub fn final_bit(&self) -> bool {
        (self.bhs[1] & 0x80) != 0
    }
    pub fn set_final(&mut self, v: bool) {
        if v { self.bhs[1] |= 0x80 } else { self.bhs[1] &= !0x80 }
    }
    pub fn total_ahs_len(&self) -> usize {
        self.bhs[4] as usize * 4
    }
    pub fn data_len(&self) -> usize {
        ((self.bhs[5] as usize) << 16) | ((self.bhs[6] as usize) << 8) | (self.bhs[7] as usize)
    }
    pub fn lun(&self) -> u64 {
        u64::from_be_bytes(self.bhs[8..16].try_into().unwrap())
    }
    pub fn set_lun(&mut self, lun: u64) {
        self.bhs[8..16].copy_from_slice(&lun.to_be_bytes());
    }
    pub fn itt(&self) -> u32 {
        u32::from_be_bytes(self.bhs[16..20].try_into().unwrap())
    }
    pub fn set_itt(&mut self, itt: u32) {
        self.bhs[16..20].copy_from_slice(&itt.to_be_bytes());
    }
    pub fn u32_at(&self, off: usize) -> u32 {
        u32::from_be_bytes(self.bhs[off..off + 4].try_into().unwrap())
    }
    pub fn set_u32_at(&mut self, off: usize, v: u32) {
        self.bhs[off..off + 4].copy_from_slice(&v.to_be_bytes());
    }
    pub fn u16_at(&self, off: usize) -> u16 {
        u16::from_be_bytes(self.bhs[off..off + 2].try_into().unwrap())
    }
    pub fn set_u16_at(&mut self, off: usize, v: u16) {
        self.bhs[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }
    pub fn isid(&self) -> [u8; 6] {
        self.bhs[8..14].try_into().unwrap()
    }
    pub fn set_isid(&mut self, isid: &[u8; 6]) {
        self.bhs[8..14].copy_from_slice(isid);
    }

    pub fn read_from<R: Read>(r: &mut R) -> io::Result<Self> {
        let mut bhs = [0u8; BHS_LEN];
        r.read_exact(&mut bhs)?;
        let ahs_len = bhs[4] as usize * 4;
        let dlen = ((bhs[5] as usize) << 16) | ((bhs[6] as usize) << 8) | (bhs[7] as usize);
        if ahs_len + dlen > MAX_DATA_SEG {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "iSCSI PDU too large"));
        }
        if ahs_len > 0 {
            let mut skip = vec![0u8; ahs_len];
            r.read_exact(&mut skip)?;
        }
        let mut data = vec![0u8; dlen];
        if dlen > 0 {
            r.read_exact(&mut data)?;
            let pad = (4 - (dlen % 4)) % 4;
            if pad > 0 {
                let mut pbuf = [0u8; 4];
                r.read_exact(&mut pbuf[..pad])?;
            }
        }
        Ok(Pdu { bhs, data })
    }

    pub fn write_to<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        let dlen = self.data.len();
        self.bhs[4] = 0; // no AHS
        self.bhs[5] = ((dlen >> 16) & 0xFF) as u8;
        self.bhs[6] = ((dlen >> 8) & 0xFF) as u8;
        self.bhs[7] = (dlen & 0xFF) as u8;
        w.write_all(&self.bhs)?;
        if dlen > 0 {
            w.write_all(&self.data)?;
            let pad = (4 - (dlen % 4)) % 4;
            if pad > 0 {
                w.write_all(&[0u8; 4][..pad])?;
            }
        }
        Ok(())
    }
}

/// Parses RFC 3720 `Key=Value\0` text pairs.
pub fn parse_kv(data: &[u8]) -> Vec<(String, String)> {
    data.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            let text = std::str::from_utf8(s).ok()?;
            let (k, v) = text.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

pub fn encode_kv(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in pairs {
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
        out.push(0);
    }
    out
}
