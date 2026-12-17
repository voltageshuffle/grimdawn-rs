//! `.arc` resource archives (version 3). Files are split into LZ4-block parts
//! of up to 256 KiB ([`MAX_PART`]); a part whose compressed size equals its decompressed size
//! is stored raw. A part that claims more than [`MAX_PART`] is refused. [`Entry::name`] borrows the archive's
//! string table (typed `&'static str`, valid while its [`Archive`] lives; a non-UTF-8 name is converted and leaked,
//! none in stock data).
//!
//! [`Archive::read`] decodes a whole entry; [`Archive::read_prefix`] decodes only the parts the first bytes lie in;
//! [`Archive::open_entry`] gives a positional reader ([`EntryReader`]) that
//! decodes only the parts a read touches (the engine reads maps region by region as the world streams in).
use crate::util::{Reader, latin1_static, lz4_max_size};
use anvil_platform::bail;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::Hex;
use anvil_platform::fs::File;
use anvil_platform::{format, string::String, vec, vec::Vec};

#[derive(Clone, Copy)]
pub struct Part {
    pub offset: u32,
    pub compressed: u32,
    pub size: u32,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    /// 1 = stored, 3 = LZ4 parts.
    pub kind: u32,
    pub offset: u32,
    pub compressed: u32,
    pub size: u32,
    pub hash: u32,
    pub filetime: u64,
    pub num_parts: u32,
    pub first_part: u32,
}

/// The most decoded bytes of one part (the format's chunk size; the largest stock part).
pub const MAX_PART: u32 = 256 << 10;

pub struct Archive {
    pub path: String,
    /// The string table [`Entry::name`] borrows from.
    _names: Vec<u8>,
    pub entries: Vec<Entry>,
    pub parts: Vec<Part>,
    len: u64,
    /// Shared by concurrent [`Archive::read`]s through positional reads (`pread`: no cursor, no lock).
    #[cfg(unix)]
    file: File,
    /// The handles [`Archive::read`]s borrow, one per read in flight: Windows serializes reads on one synchronous
    /// handle, even positional ones. A read takes a free handle or opens another, and puts it back after.
    #[cfg(windows)]
    files: anvil_platform::sync::Mutex<Vec<File>>,
}

impl Archive {
    pub fn open(path: &str) -> Result<Self> {
        let path = String::from(path);
        let file = File::open(&path).with_context(|| format!("open ", path))?;
        let len = file.len()?;
        let mut hdr = [0u8; 28];
        file.read_exact_at(&mut hdr, 0)?;
        let mut r = Reader::new(&hdr);
        if r.bytes(4)? != b"ARC\0" {
            bail!(path, ": not an ARC file");
        }
        let version = r.u32()?;
        if version != 3 {
            bail!("unsupported ARC version ", version);
        }
        let num_files = r.u32()? as usize;
        let num_parts = r.u32()? as usize;
        let parts_size = r.u32()? as usize;
        let strings_size = r.u32()? as usize;
        let toc_offset = r.u32()? as u64;
        let toc_len = parts_size as u64 + strings_size as u64 + num_files as u64 * 44;
        if toc_offset + toc_len > len {
            bail!(
                path,
                ": tables (",
                toc_len,
                " bytes at ",
                "0x",
                Hex(toc_offset),
                ") past end of file"
            );
        }
        let mut toc = vec![0u8; toc_len as usize];
        file.read_exact_at(&mut toc, toc_offset)?;
        let mut r = Reader::new(&toc[..parts_size]);
        let mut parts = Vec::with_capacity(r.capacity(num_parts, 12));
        for _ in 0..num_parts {
            parts.push(Part {
                offset: r.u32()?,
                compressed: r.u32()?,
                size: r.u32()?,
            });
        }
        // Entry names are slices of this copy of the string table, owned by the `Archive`.
        let names: Vec<u8> = toc[parts_size..parts_size + strings_size].into();
        // SAFETY: the heap block never moves or changes; `Archive::_names` keeps it alive with the entries.
        let strings: &'static [u8] = unsafe { &*core::ptr::from_ref::<[u8]>(&*names) };
        let mut r = Reader::at(&toc, parts_size + strings_size);
        let mut entries = Vec::with_capacity(r.capacity(num_files, 44));
        for _ in 0..num_files {
            let kind = r.u32()?;
            let offset = r.u32()?;
            let compressed = r.u32()?;
            let size = r.u32()?;
            let hash = r.u32()?;
            let filetime = r.u64()?;
            let num_parts = r.u32()?;
            let first_part = r.u32()?;
            let name_len = r.u32()? as usize;
            let name_off = r.u32()? as usize;
            let Some(name) = strings
                .get(name_off..)
                .and_then(|s| s.get(..name_len))
                .map(latin1_static)
            else {
                bail!(
                    path,
                    ": entry name (",
                    name_len,
                    " bytes at ",
                    "0x",
                    Hex(name_off),
                    ") outside the string table"
                );
            };
            entries.push(Entry {
                name,
                kind,
                offset,
                compressed,
                size,
                hash,
                filetime,
                num_parts,
                first_part,
            });
        }
        Ok(Self {
            path,
            _names: names,
            entries,
            parts,
            len,
            #[cfg(unix)]
            file,
            #[cfg(windows)]
            files: anvil_platform::sync::Mutex::new(vec![file]),
        })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// `e`'s parts, checked against the archive (`None`: stored whole at `e.offset`).
    fn parts_of(&self, e: &Entry) -> Result<Option<&[Part]>> {
        let past_end = |offset: u32, len: u32| offset as u64 + len as u64 > self.len;
        if e.kind == 1 || e.num_parts == 0 {
            if past_end(e.offset, e.size) {
                bail!(e.name, ": stored data past end of archive");
            }
            return Ok(None);
        }
        let first = e.first_part as usize;
        let Some(parts) = first
            .checked_add(e.num_parts as usize)
            .and_then(|end| self.parts.get(first..end))
        else {
            bail!(
                e.name,
                ": parts ",
                first,
                "+",
                e.num_parts,
                " outside the part table (",
                self.parts.len(),
                ")"
            );
        };
        let mut total = 0u64;
        for p in parts {
            if past_end(p.offset, p.compressed)
                || p.size > MAX_PART
                || p.size as usize > lz4_max_size(p.compressed as usize)
            {
                bail!(e.name, ": corrupt part at ", "0x", Hex(p.offset));
            }
            total += p.size as u64;
        }
        // The parts must decode to exactly the header size; a table that re-references one
        // region would otherwise amplify without bound.
        if total != e.size as u64 {
            bail!(
                e.name,
                ": parts decode to ",
                total,
                ", header says ",
                e.size
            );
        }
        Ok(Some(parts))
    }

    pub fn read(&self, e: &Entry) -> Result<Vec<u8>> {
        let parts = self.parts_of(e)?;
        let mut out = vec![0; e.size as usize];
        self.with_file(|file| {
            let Some(parts) = parts else {
                return Ok(file.read_exact_at(&mut out, e.offset as u64)?);
            };
            let (mut buf, mut at) = (Vec::new(), 0);
            for p in parts {
                let end = at + p.size as usize;
                decode_part(file, p, &mut buf, &mut out[at..end])
                    .with_context(|| format!("part of ", e.name))?;
                at = end;
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// The first `n` bytes of an entry (all of it when shorter), decoding only the parts they lie in:
    /// a header check reads kilobytes, not a 650 MB map.
    pub fn read_prefix(&self, e: &Entry, n: usize) -> Result<Vec<u8>> {
        let parts = self.parts_of(e)?;
        let n = n.min(e.size as usize);
        let mut out = vec![0; n];
        self.with_file(|file| {
            let Some(parts) = parts else {
                return Ok(file.read_exact_at(&mut out, e.offset as u64)?);
            };
            let (mut buf, mut whole, mut at) = (Vec::new(), Vec::new(), 0);
            for p in parts {
                if at >= n {
                    break;
                }
                let size = p.size as usize;
                let end = (at + size).min(n);
                let decoded = if end - at == size {
                    decode_part(file, p, &mut buf, &mut out[at..end])
                } else {
                    // A part decodes whole; only the wanted slice is kept.
                    whole.resize(size, 0);
                    decode_part(file, p, &mut buf, &mut whole)
                        .map(|()| out[at..end].copy_from_slice(&whole[..end - at]))
                };
                decoded.with_context(|| format!("part of ", e.name))?;
                at = end;
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// Runs `read` on a handle of the archive: unix shares `file`; Windows lends one of `files` for the call.
    fn with_file<T>(&self, read: impl FnOnce(&File) -> Result<T>) -> Result<T> {
        #[cfg(unix)]
        return read(&self.file);
        #[cfg(windows)]
        {
            let free = self.files.lock().pop();
            let file = match free {
                Some(f) => f,
                None => File::open(&self.path).with_context(|| format!("open ", self.path))?,
            };
            let r = read(&file);
            self.files.lock().push(file);
            r
        }
    }

    /// A seekable reader of `e` on a file handle of its own (no contention with [`Archive::read`]).
    pub fn open_entry(&self, e: &Entry) -> Result<EntryReader> {
        let parts = self.parts_of(e)?;
        let file = File::open(&self.path).with_context(|| format!("open ", self.path))?;
        let layout = match parts {
            None => Layout::Stored {
                offset: e.offset as u64,
            },
            Some(parts) => {
                let mut starts = Vec::with_capacity(parts.len());
                let mut at = 0u64;
                for p in parts {
                    starts.push(at);
                    at += p.size as u64;
                }
                Layout::Parts {
                    parts: parts.into(),
                    starts,
                    recent: Vec::with_capacity(RECENT_PARTS),
                    compressed: Vec::new(),
                }
            }
        };
        Ok(EntryReader {
            file,
            size: e.size as u64,
            layout,
        })
    }
}

/// Decodes part `p` of `file` into `out` (`p.size` bytes), reading its compressed bytes through `buf`.
fn decode_part(file: &File, p: &Part, buf: &mut Vec<u8>, out: &mut [u8]) -> Result<()> {
    if p.compressed == p.size {
        return Ok(file.read_exact_at(out, p.offset as u64)?);
    }
    buf.resize(p.compressed as usize, 0);
    file.read_exact_at(buf, p.offset as u64)?;
    let n = anvil_codec::lz4::decompress_into(buf, out).with_context(|| {
        anvil_platform::err!("part at ", "0x", Hex(p.offset), ": malformed LZ4 block")
    })?;
    if n != p.size as usize {
        bail!(
            "part at ",
            "0x",
            Hex(p.offset),
            " decompressed to ",
            n,
            ", expected ",
            p.size
        );
    }
    Ok(())
}

/// The decoded parts an [`EntryReader`] keeps: a read that ends inside a part and the next one that
/// continues it decode that part once.
const RECENT_PARTS: usize = 2;

enum Layout {
    Stored {
        offset: u64,
    },
    Parts {
        parts: Vec<Part>,
        /// Each part's offset in the decoded entry.
        starts: Vec<u64>,
        /// The last decoded LZ4 parts, most recent last: (part index, bytes).
        recent: Vec<(usize, Vec<u8>)>,
        compressed: Vec<u8>,
    },
}

/// One archive entry as a positional stream ([`Archive::open_entry`]; `map::Source` wraps it). A read decodes only
/// the parts it covers: a whole LZ4 part straight into the caller's buffer, a raw part read in place, and a part
/// read in pieces through a small cache of the last [`RECENT_PARTS`] decoded parts.
pub struct EntryReader {
    file: File,
    size: u64,
    layout: Layout,
}

impl EntryReader {
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// Reads up to the end of the part (or stored run) holding `pos` into the front of `buf`; the bytes read
    /// (0 at the end of the entry).
    fn read_at(&mut self, buf: &mut [u8], pos: u64) -> Result<usize> {
        let left = self.size.saturating_sub(pos);
        let n = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        if n == 0 {
            return Ok(0);
        }
        Ok(match &mut self.layout {
            Layout::Stored { offset } => self.file.read_at(&mut buf[..n], *offset + pos)?,
            Layout::Parts {
                parts,
                starts,
                recent,
                compressed,
            } => {
                // The last part starting at or before `pos` (zero-size parts share the next one's start).
                let i = starts.partition_point(|&s| s <= pos) - 1;
                let p = &parts[i];
                let within = (pos - starts[i]) as usize;
                let n = n.min(p.size as usize - within);
                let out = &mut buf[..n];
                if p.compressed == p.size {
                    self.file
                        .read_exact_at(out, p.offset as u64 + within as u64)?;
                } else if let Some(k) = recent.iter().position(|(j, _)| *j == i) {
                    out.copy_from_slice(&recent[k].1[within..within + n]);
                } else if n == p.size as usize {
                    decode_part(&self.file, p, compressed, out)?;
                } else {
                    let mut bytes = if recent.len() == RECENT_PARTS {
                        recent.remove(0).1
                    } else {
                        Vec::new()
                    };
                    bytes.resize(p.size as usize, 0);
                    decode_part(&self.file, p, compressed, &mut bytes)?;
                    out.copy_from_slice(&bytes[within..within + n]);
                    recent.push((i, bytes));
                }
                n
            }
        })
    }
}

impl EntryReader {
    pub(crate) fn read_exact_at(&mut self, mut offset: u64, mut bytes: &mut [u8]) -> Result<()> {
        while !bytes.is_empty() {
            let n = self.read_at(bytes, offset)?;
            if n == 0 {
                bail!("read past the end of the entry");
            }
            bytes = &mut bytes[n..];
            offset += n as u64;
        }
        Ok(())
    }
}
