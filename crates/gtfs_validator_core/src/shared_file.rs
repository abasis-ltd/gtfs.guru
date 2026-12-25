//! One open archive shared by all tables: positioned reads, and the last
//! 64 KiB (directory, or a whole small feed) kept in memory.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

#[cfg(any(unix, windows))]
type Handle = File;
#[cfg(not(any(unix, windows)))]
type Handle = std::sync::Mutex<File>;

const TAIL_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct SharedFile {
    file: Arc<Handle>,
    len: u64,
    tail_start: u64,
    tail: Arc<[u8]>,
    pos: u64,
}

impl SharedFile {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        #[cfg(not(any(unix, windows)))]
        let file = std::sync::Mutex::new(file);
        let tail_start = len.saturating_sub(TAIL_BYTES);
        let mut tail = vec![0; (len - tail_start) as usize];
        let mut done = 0;
        while done < tail.len() {
            match read_at(&file, &mut tail[done..], tail_start + done as u64)? {
                0 => break,
                n => done += n,
            }
        }
        tail.truncate(done);
        Ok(Self {
            file: Arc::new(file),
            len,
            tail_start,
            tail: tail.into(),
            pos: 0,
        })
    }
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], pos: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, pos)
}
#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], pos: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, pos)
}
#[cfg(not(any(unix, windows)))]
fn read_at(file: &Handle, buf: &mut [u8], pos: u64) -> io::Result<usize> {
    let mut file = file
        .lock()
        .map_err(|_| io::Error::other("archive lock poisoned"))?;
    file.seek(SeekFrom::Start(pos))?;
    file.read(buf)
}

impl Read for SharedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = if self.pos >= self.tail_start {
            let from = (self.pos - self.tail_start).min(self.tail.len() as u64) as usize;
            let n = buf.len().min(self.tail.len() - from);
            buf[..n].copy_from_slice(&self.tail[from..from + n]);
            n
        } else {
            read_at(&self.file, buf, self.pos)?
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SharedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}
