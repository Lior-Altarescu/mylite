// Classic compressed frames contain arbitrary portions of the underlying
// packet stream. Their sequence is independent of the classic packet IDs.
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::io::{self, BufReader, Cursor, Read, Write};

pub const CLIENT_COMPRESS: u8 = 32;
pub struct Transport<S> {
    socket: BufReader<S>,
    inflated: Cursor<Vec<u8>>,
    next: Option<u8>,
}

impl<S: Read> Transport<S> {
    pub fn new(socket: S) -> Self {
        Self {
            socket: BufReader::new(socket),
            inflated: Cursor::default(),
            next: None,
        }
    }
    pub fn begin_command(&mut self) {
        self.next = Some(0);
    }
}

impl<S: Read> Read for Transport<S> {
    fn read(&mut self, target: &mut [u8]) -> io::Result<usize> {
        let Some(seq) = self.next else {
            return self.socket.read(target);
        };
        if target.is_empty() {
            return Ok(0);
        }
        let n = self.inflated.read(target)?;
        if n != 0 {
            return Ok(n);
        }
        let mut header = [0; 7];
        self.socket.read_exact(&mut header)?;
        let size = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
        let plain = u32::from_le_bytes([header[4], header[5], header[6], 0]) as usize;
        if size == 0 || header[3] != seq {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid compressed frame",
            ));
        }
        self.next = Some(seq.wrapping_add(1));
        let mut frame = vec![0; size];
        self.socket.read_exact(&mut frame)?;
        if plain != 0 {
            let mut data = Vec::with_capacity(plain);
            ZlibDecoder::new(frame.as_slice())
                .take(plain as u64 + 1)
                .read_to_end(&mut data)?;
            if data.len() != plain {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "wrong decompressed length",
                ));
            }
            frame = data;
        }
        self.inflated = Cursor::new(frame);
        self.inflated.read(target)
    }
}

impl<S: Write> Write for Transport<S> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(seq) = self.next else {
            return self.socket.get_mut().write(data);
        };
        if data.is_empty() {
            return Ok(0);
        }
        let chunk = &data[..data.len().min(0xff_fffe)];
        let compressed = if chunk.len() >= 50 {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(chunk)?;
            encoder.finish()?
        } else {
            Vec::new()
        };
        let (payload, original) = if !compressed.is_empty() && compressed.len() < chunk.len() {
            (compressed.as_slice(), chunk.len() as u32)
        } else {
            (chunk, 0)
        };
        let mut header = [0; 7];
        header[..3].copy_from_slice(&(payload.len() as u32).to_le_bytes()[..3]);
        header[3] = seq;
        header[4..].copy_from_slice(&original.to_le_bytes()[..3]);
        self.socket.get_mut().write_all(&header)?;
        self.socket.get_mut().write_all(payload)?;
        self.next = Some(seq.wrapping_add(1));
        Ok(chunk.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.get_mut().flush()
    }
}
