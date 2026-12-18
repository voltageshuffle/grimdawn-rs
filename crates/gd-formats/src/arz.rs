//! `.arz` game database (version 3): a string table plus LZ4-compressed
//! records of typed key/value arrays.
//!
//! [`Arz::parse`] leaks the file bytes: the string table, class names, record names, field keys and
//! string values of every decoded [`Record`] are `&'static str` slices of them (a non-UTF-8 string is
//! converted once and leaked), so a decode copies no text and a record is a `Vec` of fields. Nothing is freed,
//! so a database is opened once per process: the install's at start-up ([`crate::vfs::Database::open`]) and each
//! mod's on its first mount (kept for later mounts).
//!
//! Field lookup ([`Record::get`]) is case-insensitive, first match wins, by binary search in a sorted key-hash
//! index built with the record ([`Arz`] hashes its string table once at open, so a decode looks its keys' hashes
//! up). A field's values are [`Values`]: the single value nearly every field has is kept inline, so a decode
//! allocates per record, not per field. [`Record::edit`] changes the fields and rebuilds the index.
//!
//! A consumer's value derived from a record's fields (parsed equations, baked loot tables, ...) lives in a
//! typed side table, a `static` [`Side<T>`] per consumer kind: one dense `Vec<Once<T>>` per database layer
//! (the install's records, and each mounted mod's), indexed by the record's dense slot in its layer. A
//! decoded record stores its (layer, slot) ([`Record::slot`]); layers never share slots, so a mod's record
//! and the install's record it replaces have separate values. [`Side::get`] is lock-free and the value is a
//! stable `&T`. A record not decoded from a database (a clone, [`Record::new`], an [`Record::edit`]ed one)
//! has no slot: [`Side::get`] is `None` and [`Side::get_or_fresh`] makes the value for the call.
//!
//! A record that claims more than [`MAX_RECORD`] decoded bytes is refused.
use crate::util::{Reader, latin1_static, lz4_block};
use anvil_platform::bail;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::Hex;
use anvil_platform::slice::SliceSort as _;
use anvil_platform::string::StrExt as _;
use anvil_platform::{format, vec::Vec};

use anvil_platform::sync::atomic::{AtomicU32, Ordering};

/// Most database layers (the install's and each mod's) one process mounts; every [`Side`] has a table
/// of this many layers, each allocated on first use.
const MAX_LAYERS: usize = 1024;

static LAYERS: AtomicU32 = AtomicU32::new(0);
/// Record count of each layer.
static LAYER_LEN: [AtomicU32; MAX_LAYERS] = [const { AtomicU32::new(0) }; MAX_LAYERS];

/// A new layer id; its records are counted by [`set_layer_len`].
pub(crate) fn alloc_layer() -> u32 {
    let l = LAYERS.fetch_add(1, Ordering::Relaxed);
    // One layer per distinct mod mounted: the player's mod count, not ours.
    if l as usize >= MAX_LAYERS {
        anvil_platform::process::abort();
    }
    l
}

pub(crate) fn set_layer_len(layer: u32, len: u32) {
    LAYER_LEN[layer as usize].store(len, Ordering::Relaxed);
}

/// Records [`Record::derive`] gives a slot, in one shared layer; later ones have none.
const DERIVED_MAX: u32 = 8192;
static DERIVED_LAYER: anvil_platform::sync::Once<u32> = anvil_platform::sync::Once::new();
static DERIVED_NEXT: AtomicU32 = AtomicU32::new(0);

/// A record's place in its database layer: `layer` is [`alloc_layer`]'s id, `index` the dense record index.
#[derive(Clone, Copy)]
pub struct Slot {
    pub layer: u32,
    pub index: u32,
}

/// A consumer's values derived from records, one `Once<T>` per record of each layer (see the module doc).
pub struct Side<T>([anvil_platform::sync::Once<Vec<anvil_platform::sync::Once<T>>>; MAX_LAYERS]);

impl<T> Side<T> {
    pub const fn new() -> Self {
        Self([const { anvil_platform::sync::Once::new() }; MAX_LAYERS])
    }
}

impl<T> Default for Side<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + Sync> Side<T> {
    fn cell(&self, rec: &Record) -> Option<&anvil_platform::sync::Once<T>> {
        let Slot { layer, index } = rec.slot?;
        let table = self.0[layer as usize].call_once(|| {
            (0..LAYER_LEN[layer as usize].load(Ordering::Relaxed))
                .map(|_| anvil_platform::sync::Once::new())
                .collect()
        });
        Some(&table[index as usize])
    }

    /// `rec`'s value, made by `make` on first use; `None` for a record without a slot.
    pub fn get<'a>(&'a self, rec: &Record, make: impl FnOnce() -> T) -> Option<&'a T> {
        self.cell(rec).map(|c| c.call_once(make))
    }

    /// [`Self::get`], or the value `make` builds for this call when `rec` has no slot.
    pub fn get_or_fresh<'a>(&'a self, rec: &Record, make: impl FnOnce() -> T) -> Derived<'a, T> {
        match self.cell(rec) {
            Some(c) => Derived::Cached(c.call_once(make)),
            None => Derived::Fresh(make()),
        }
    }
}

/// A derived value: shared in its side table, or made for the call ([`Side::get_or_fresh`]).
pub enum Derived<'a, T> {
    Cached(&'a T),
    Fresh(T),
}

impl<T> core::ops::Deref for Derived<'_, T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        match self {
            Self::Cached(v) => v,
            Self::Fresh(v) => v,
        }
    }
}

/// The most decoded bytes of one record (a hundredfold the largest known one).
pub const MAX_RECORD: u32 = 4 << 20;

/// The most records of one database (the install has under 100k); the vfs packs a record index into this many bits.
pub const MAX_RECORDS: usize = 1 << 26;

#[derive(Clone, Copy)]
pub struct RecordHeader {
    pub name: u32,
    pub class: &'static str,
    pub offset: u32,
    pub compressed: u32,
    pub size: u32,
    pub filetime: u64,
}

pub struct Arz {
    pub strings: Vec<&'static str>,
    /// [`key_hash`] of each string, by string index.
    hashes: Vec<u32>,
    pub records: Vec<RecordHeader>,
    data: &'static [u8],
}

/// One database record: its fields in file order and their key index.
pub struct Record {
    pub name: &'static str,
    pub class: &'static str,
    fields: Vec<(&'static str, Values)>,
    /// `key hash << 32 | field index`, sorted.
    keys: Vec<u64>,
    /// `None` for a record not decoded from a database layer ([`Side`]).
    slot: Option<Slot>,
}

/// A field's values, read as a `[RawValue]`: one inline (nearly every field of the stock data), else
/// on the heap (none or several).
#[derive(Clone, PartialEq)]
pub enum Values {
    One(RawValue),
    Many(Vec<RawValue>),
}

impl Default for Values {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl core::ops::Deref for Values {
    type Target = [RawValue];

    #[inline]
    fn deref(&self) -> &[RawValue] {
        match self {
            Self::One(v) => core::slice::from_ref(v),
            Self::Many(v) => v,
        }
    }
}

impl core::ops::DerefMut for Values {
    #[inline]
    fn deref_mut(&mut self) -> &mut [RawValue] {
        match self {
            Self::One(v) => core::slice::from_mut(v),
            Self::Many(v) => v,
        }
    }
}

impl From<Vec<RawValue>> for Values {
    fn from(mut v: Vec<RawValue>) -> Self {
        match v.len() {
            1 => Self::One(v.pop().unwrap()),
            _ => Self::Many(v),
        }
    }
}

impl From<RawValue> for Values {
    fn from(v: RawValue) -> Self {
        Self::One(v)
    }
}

impl FromIterator<RawValue> for Values {
    fn from_iter<I: IntoIterator<Item = RawValue>>(iter: I) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}

/// FNV-1a of the ASCII-lowercased key (keys compare with `eq_ignore_ascii_case`).
#[inline]
fn key_hash(key: &str) -> u32 {
    key.bytes().fold(0x811c_9dc5, |h, b| {
        (h ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193)
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum RawValue {
    Int(i32),
    Float(f32),
    Str(&'static str),
    Bool(bool),
}

impl Arz {
    pub fn open(path: &str) -> Result<Self> {
        let data = anvil_platform::fs::read(path).with_context(|| format!("read ", path))?;
        Self::parse(data)
    }

    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let data: &'static [u8] = data.leak();
        let mut r = Reader::new(data);
        let magic = r.u16()?;
        let version = r.u16()?;
        if magic != 2 || version != 3 {
            bail!("unsupported ARZ header ", magic, "/", version);
        }
        let rec_start = r.u32()? as usize;
        let _rec_size = r.u32()?;
        let rec_count = r.u32()? as usize;
        if rec_count > MAX_RECORDS {
            bail!("database of ", rec_count, " records exceeds ", MAX_RECORDS);
        }
        let str_start = r.u32()? as usize;
        let str_size = r.u32()? as usize;

        let mut strings = Vec::new();
        let mut r = Reader::at(data, str_start);
        while r.pos < str_start + str_size {
            let n = r.u32()?;
            for _ in 0..n {
                let len = r.u32()? as usize;
                strings.push(latin1_static(r.bytes(len)?));
            }
        }
        let mut r = Reader::at(data, rec_start);
        // A header is at least 28 bytes (an empty class name).
        let mut records = Vec::with_capacity(r.capacity(rec_count, 28));
        for _ in 0..rec_count {
            let name = r.u32()?;
            if name as usize >= strings.len() {
                bail!(
                    "record name ",
                    name,
                    " outside the string table (",
                    strings.len(),
                    ")"
                );
            }
            let len = r.u32()? as usize;
            let class = latin1_static(r.bytes(len)?);
            let Some(offset) = r.u32()?.checked_add(24) else {
                bail!("record data offset overflows");
            };
            let compressed = r.u32()?;
            let size = r.u32()?;
            let filetime = r.u64()?;
            records.push(RecordHeader {
                name,
                class,
                offset,
                compressed,
                size,
                filetime,
            });
        }
        let hashes = strings.iter().map(|s| key_hash(s)).collect();
        Ok(Self {
            strings,
            hashes,
            records,
            data,
        })
    }

    pub fn record_name(&self, h: &RecordHeader) -> &'static str {
        self.strings[h.name as usize]
    }

    fn string(&self, i: u32) -> Result<&'static str> {
        self.strings.get(i as usize).copied().with_context(|| {
            format!(
                "string ",
                i,
                " outside the string table (",
                self.strings.len(),
                ")"
            )
        })
    }

    pub fn decode(&self, h: &RecordHeader) -> Result<Record> {
        let start = h.offset as usize;
        let src = start
            .checked_add(h.compressed as usize)
            .and_then(|end| self.data.get(start..end))
            .with_context(|| {
                format!(
                    "record data (",
                    h.compressed,
                    " bytes at ",
                    "0x",
                    Hex(start),
                    ") past end of file"
                )
            })?;
        if h.size > MAX_RECORD {
            bail!("record of ", h.size, " bytes exceeds ", MAX_RECORD);
        }
        let buf = lz4_block(src, h.size as usize)?;
        let mut r = Reader::new(&buf);
        let cap = r.capacity(r.remaining() / 8, 8);
        let mut fields = Vec::with_capacity(cap);
        let mut keys = Vec::with_capacity(cap);
        let value = |ty: u16, raw: u32| -> Result<RawValue> {
            Ok(match ty {
                0 => RawValue::Int(raw as i32),
                1 => RawValue::Float(f32::from_bits(raw)),
                2 => RawValue::Str(self.string(raw)?),
                3 => RawValue::Bool(raw != 0),
                _ => bail!("unknown value type ", ty),
            })
        };
        while r.remaining() >= 8 {
            let ty = r.u16()?;
            let count = r.u16()? as usize;
            let key = r.u32()?;
            let vals = if count == 1 {
                Values::One(value(ty, r.u32()?)?)
            } else {
                let mut vals = Vec::with_capacity(r.capacity(count, 4));
                for _ in 0..count {
                    vals.push(value(ty, r.u32()?)?);
                }
                Values::Many(vals)
            };
            let k = self.string(key)?;
            keys.push(u64::from(self.hashes[key as usize]) << 32 | fields.len() as u64);
            fields.push((k, vals));
        }
        keys.unstable_sort();
        Ok(Record::with_keys(
            self.record_name(h),
            h.class,
            fields,
            keys,
        ))
    }

    pub fn find(&self, name: &str) -> Option<&RecordHeader> {
        self.records
            .iter()
            .find(|h| self.record_name(h).eq_ignore_ascii_case(name))
    }
}

fn index_of(fields: &[(&str, Values)]) -> Vec<u64> {
    let mut keys: Vec<u64> = fields
        .iter()
        .enumerate()
        .map(|(i, (k, _))| u64::from(key_hash(k)) << 32 | i as u64)
        .collect();
    keys.unstable_sort();
    keys
}

impl Clone for Record {
    /// The clone has no [`Slot`].
    fn clone(&self) -> Self {
        Self::with_keys(
            self.name,
            self.class,
            self.fields.clone(),
            self.keys.clone(),
        )
    }
}

impl Record {
    pub fn new(
        name: &'static str,
        class: &'static str,
        fields: Vec<(&'static str, Values)>,
    ) -> Self {
        let keys = index_of(&fields);
        Self::with_keys(name, class, fields, keys)
    }

    /// A copy of `self` with `fields` (a filtered or rewritten record: same name and class), made once per source
    /// record and kept by the caller (a [`Side`] table). It gets its own [`Slot`] in a shared layer of
    /// [`DERIVED_MAX`] records, so its derived values are cached like a database record's; none when `self` has
    /// no slot or the layer is full.
    pub fn derive(&self, fields: Vec<(&'static str, Values)>) -> Self {
        let mut rec = Self::new(self.name, self.class, fields);
        if self.slot.is_some() {
            let layer = *DERIVED_LAYER.call_once(|| {
                let layer = alloc_layer();
                set_layer_len(layer, DERIVED_MAX);
                layer
            });
            let index = DERIVED_NEXT.fetch_add(1, Ordering::Relaxed);
            if index < DERIVED_MAX {
                rec.slot = Some(Slot { layer, index });
            }
        }
        rec
    }

    /// `keys`: each field's `key hash << 32 | field index`, sorted.
    fn with_keys(
        name: &'static str,
        class: &'static str,
        fields: Vec<(&'static str, Values)>,
        keys: Vec<u64>,
    ) -> Self {
        Self {
            name,
            class,
            fields,
            keys,
            slot: None,
        }
    }

    /// The fields in file order.
    pub fn fields(&self) -> &[(&'static str, Values)] {
        &self.fields
    }

    /// Changes the fields with `f`, then rebuilds the key index and drops the [`Slot`] (derived values of the old fields no longer apply).
    pub fn edit(&mut self, f: impl FnOnce(&mut Vec<(&'static str, Values)>)) {
        f(&mut self.fields);
        self.keys = index_of(&self.fields);
        self.slot = None;
    }

    pub fn slot(&self) -> Option<Slot> {
        self.slot
    }

    pub(crate) fn set_slot(&mut self, slot: Slot) {
        self.slot = Some(slot);
    }

    pub fn get(&self, key: &str) -> Option<&[RawValue]> {
        // Equal hashes are sorted by field index: the first matching key is the first field.
        let h = u64::from(key_hash(key));
        let i = self.keys[self.keys.partition_point(|&e| e >> 32 < h)..]
            .iter()
            .take_while(|&&e| e >> 32 == h)
            .map(|&e| e as u32 as usize)
            .find(|&i| self.fields[i].0.eq_ignore_ascii_case(key))?;
        Some(&self.fields[i].1)
    }

    /// First value as a string (empty strings count as missing).
    pub fn str(&self, key: &str) -> Option<&'static str> {
        match self.get(key)?.first()? {
            RawValue::Str(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }

    /// The non-empty string values of field `key`.
    pub fn strs_iter(&self, key: &str) -> impl Iterator<Item = &'static str> {
        self.get(key).unwrap_or(&[]).iter().filter_map(|v| match v {
            RawValue::Str(s) if !s.is_empty() => Some(*s),
            _ => None,
        })
    }

    pub fn strs(&self, key: &str) -> Vec<&'static str> {
        self.strs_iter(key).collect()
    }

    pub fn f32(&self, key: &str) -> Option<f32> {
        self.get(key)?.first()?.as_f32()
    }

    pub fn f32s_iter(&self, key: &str) -> impl Iterator<Item = f32> {
        self.get(key)
            .unwrap_or(&[])
            .iter()
            .filter_map(RawValue::as_f32)
    }

    pub fn f32s(&self, key: &str) -> Vec<f32> {
        self.f32s_iter(key).collect()
    }

    /// An integer field as stored; other value types go through [`Record::f32`] (truncated).
    pub fn i32(&self, key: &str) -> Option<i32> {
        match self.get(key)?.first()? {
            RawValue::Int(i) => Some(*i),
            v => v.as_f32().map(|f| f as i32),
        }
    }

    pub fn bool(&self, key: &str) -> bool {
        self.f32(key).is_some_and(|f| f != 0.0)
    }
}

impl RawValue {
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            RawValue::Int(i) => Some(*i as f32),
            RawValue::Float(f) => Some(*f),
            RawValue::Bool(b) => Some(*b as i32 as f32),
            RawValue::Str(s) => s.parse_as(),
        }
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;
    use anvil_platform::string::StrExt;
    use anvil_platform::string::ToString;

    /// The lookup without the index: the first case-insensitive match in field order.
    fn linear<'a>(r: &'a Record, key: &str) -> Option<&'a [RawValue]> {
        r.fields()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| &v[..])
    }

    /// Every key of `r`, in its own, upper and lower case, plus a missing one, finds what the scan does.
    fn agrees(r: &Record) {
        for (k, _) in r.fields().iter() {
            for q in [
                k.to_string(),
                k.to_ascii_uppercase(),
                k.to_ascii_lowercase(),
            ] {
                assert!(r.get(&q) == linear(r, &q));
            }
            let missing = format!(k, "#");
            assert!(r.get(&missing).is_none());
        }
    }

    #[test_case]
    fn indexed_get_equals_the_linear_scan_on_game_records() {
        let Some(root) = crate::testdata::game() else {
            return;
        };
        let db = Arz::open(&anvil_platform::path::join(&root, "database/database.arz"))
            .ok()
            .unwrap();
        for h in db.records.iter().step_by(97) {
            agrees(&db.decode(h).ok().unwrap());
        }
    }
}
