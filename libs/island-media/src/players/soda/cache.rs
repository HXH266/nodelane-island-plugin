//! 只读汽水音乐 4.0 的 LMDB v2 索引与 msgpackr 记录，不打开锁文件或音频文件。
use crate::{media::Target, runtime::Wait};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};

const PAGE: usize = 4096;
const HEADER: usize = 24;

fn u16le(bytes: &[u8]) -> Option<usize> {
    Some(u16::from_le_bytes(*bytes.first_chunk()?) as usize)
}

fn u64le(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.first_chunk()?))
}

fn committed(db: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    // 两个元页轮流提交，取事务号最大的主库根页。其他页布局不能沿用这些偏移。
    let mut pages = [0; PAGE * 2];
    db.rewind().ok()?;
    db.read_exact(&mut pages).ok()?;
    pages
        .as_chunks::<PAGE>()
        .0
        .iter()
        .filter(|p| {
            p[24..32] == [0xde, 0xc0, 0xef, 0xbe, 2, 0, 0, 0]
                && p[48..52] == (PAGE as u32).to_le_bytes()
        })
        .filter_map(|p| Some((u64le(&p[152..])?, u64le(&p[136..])?)))
        .max()
}

fn index(
    db: &mut (impl Read + Seek),
    (tx, root): (u64, u64),
    wait: &Wait,
) -> Option<Vec<(u64, u64, usize)>> {
    let mut pages = vec![root];
    let mut entries = Vec::new();
    let mut page = [0; PAGE];
    // 仅遍历在用索引，不能从已删除或正在改写的空闲页拼接歌词。
    let mut budget = 128usize;
    while let Some(number) = pages.pop() {
        wait.check().ok()?;
        budget = budget.checked_sub(1)?;
        db.seek(SeekFrom::Start(number.checked_mul(PAGE as u64)?))
            .ok()?;
        db.read_exact(&mut page).ok()?;
        if u64le(&page)? != number || u64le(&page[8..])? > tx {
            return None;
        }
        let kind = u16le(&page[18..])?;
        let data = &page[HEADER..];
        let (offsets, []) = data.get(..u16le(&page[20..])?)?.as_chunks::<2>() else {
            return None;
        };
        for &offset in offsets {
            let node = data.get(u16::from_le_bytes(offset) as usize..)?;
            let value = u32::from_le_bytes(*node.first_chunk()?);
            match kind {
                1 => pages.push(u64::from(value)),
                // 叶节点的溢出引用含页号、写入事务号和连续页数，键长以字节计。
                2 if u16le(node.get(4..)?)? == 1 => {
                    let key_len = u16le(node.get(6..)?)?;
                    let overflow = node.get(8 + key_len..)?;
                    let number = u64le(overflow)?;
                    let written = u64le(&overflow[8..])?;
                    if written <= tx && value <= 256 * 1024 {
                        entries.push((written, number, value as usize));
                    }
                }
                2 => {}
                _ => return None,
            }
        }
    }
    entries.sort_unstable();
    Some(entries)
}

pub(super) fn find(
    db: &mut (impl Read + Seek),
    track: &Target,
    duration: f64,
    wait: &Wait,
) -> Option<String> {
    let snapshot = committed(db)?;
    let entries = index(db, snapshot, wait)?;
    // 优先新写入的曲目。单次最多读取 32 MiB 元数据，切歌和卸载时按记录中断。
    let mut remaining = 32 * 1024 * 1024usize;
    let mut buf = Vec::new();
    let title = track.title.trim().as_bytes();
    for (written, number, len) in entries.into_iter().rev() {
        wait.check().ok()?;
        remaining = remaining.checked_sub(HEADER + len)?;
        buf.resize(HEADER + len, 0);
        db.seek(SeekFrom::Start(number.checked_mul(PAGE as u64)?))
            .ok()?;
        db.read_exact(&mut buf).ok()?;
        let bytes = &buf[HEADER..];
        if u64le(&buf)? == number
            && u64le(&buf[8..])? == written
            && u16le(&buf[18..])? == 4
            && u32::from_le_bytes(*buf[20..].first_chunk()?) as usize == buf.len().div_ceil(PAGE)
            && !title.is_empty()
            && bytes.windows(title.len()).any(|w| w == title)
            && let Some(entry) = unpack(bytes)
            && let Some(lrc) = super::matched(&entry, track, duration)
        {
            // 不持有客户端的读锁，命中后再确认遍历期间没有换代。
            return (committed(db)? == snapshot).then_some(lrc);
        }
    }
    None
}

fn unpack(bytes: &[u8]) -> Option<Value> {
    let mut reader = Reader {
        bytes,
        keys: std::array::from_fn(|_| Vec::new()),
    };
    let entry = reader.value(0, true)?;
    reader.bytes.is_empty().then_some(entry)
}

struct Reader<'a> {
    bytes: &'a [u8],
    keys: [Vec<&'a str>; 64],
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        self.bytes.split_off_first().copied()
    }

    fn number(&mut self, size: usize) -> Option<u64> {
        let mut n = [0; 8];
        n[8 - size..].copy_from_slice(self.bytes.split_off(..size)?);
        Some(u64::from_be_bytes(n))
    }

    fn text(&mut self, tag: u8) -> Option<&'a str> {
        let len = match tag {
            0xa0..=0xbf => (tag & 31) as usize,
            0xd9..=0xdb => self.number(1 << (tag - 0xd9))? as usize,
            _ => return None,
        };
        std::str::from_utf8(self.bytes.split_off(..len)?).ok()
    }

    fn count(&mut self, tag: u8) -> Option<usize> {
        match tag {
            0x90..=0x9f => Some((tag & 15) as usize),
            0xdc => Some(self.number(2)? as usize),
            _ => None,
        }
    }

    // msgpackr 用 fixext1('r', ID) 定义字段顺序，后面的同形对象只写 ID。
    fn schema(&mut self, id: u8) -> Option<()> {
        let tag = self.byte()?;
        let count = self.count(tag)?;
        if count > 128 {
            return None;
        }
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let tag = self.byte()?;
            keys.push(self.text(tag)?);
        }
        *self.keys.get_mut(id.checked_sub(0x40)? as usize)? = keys;
        Some(())
    }

    // 只保留匹配和取词用的字段。其他值也须按结构跳过，字符串内的同名字段不能参与匹配。
    fn value(&mut self, depth: u8, keep: bool) -> Option<Value> {
        if depth > 24 {
            return None;
        }
        let tag = self.byte()?;
        let mut result = Value::Null;
        match tag {
            0x00..=0x3f => result = tag.into(),
            0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => {}
            0xca | 0xcb => {
                self.number(4 << (tag - 0xca))?;
            }
            0xcc..=0xcf => result = self.number(1 << (tag - 0xcc))?.into(),
            0xd0..=0xd3 => {
                self.number(1 << (tag - 0xd0))?;
            }
            0xa0..=0xbf | 0xd9..=0xdb => {
                let text = self.text(tag)?;
                if keep {
                    result = text.into()
                }
            }
            0x90..=0x9f | 0xdc => {
                let mut array = Vec::new();
                for _ in 0..self.count(tag)? {
                    let item = self.value(depth + 1, keep)?;
                    if keep {
                        array.push(item)
                    }
                }
                if keep {
                    result = Value::Array(array)
                }
            }
            0xd4 | 0x40..=0x7f => {
                const KEEP: &[&str] = &[
                    "info",
                    "mediaDetail",
                    "playable",
                    "track",
                    "name",
                    "artists",
                    "duration",
                    "lyrics",
                    "content",
                    "type",
                ];
                let id = if tag == 0xd4 {
                    let kind = self.byte()?;
                    let id = self.byte()?;
                    if kind == 0 {
                        return Some(Value::Null);
                    }
                    if kind != b'r' {
                        return None;
                    }
                    self.schema(id)?;
                    id
                } else {
                    tag
                };
                let index = (id - 0x40) as usize;
                for i in 0..self.keys[index].len() {
                    let key = *self.keys[index].get(i)?;
                    let save = keep && KEEP.contains(&key);
                    let value = self.value(depth + 1, save)?;
                    if save {
                        result[key] = value
                    }
                }
            }
            _ => return None,
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{callbacks::Callbacks, runtime::Event};
    use std::io::Cursor;

    #[test]
    fn reads_only_committed_matching_tracks_and_preserves_word_timing() {
        // 模拟双歌手共享字段定义。无关字段也含歌名，不能靠检索字节决定命中。
        let mut entry = b"\xd4r@\x92\xa5other\xa4info\xa5Wrong\xd4rA\x91\xabmediaDetail\
            \xd4rB\x92\xa8playable\xa6lyrics\xd4rC\x91\xa5track\
            \xd4rD\x93\xa4name\xa8duration\xa7artists\xa4Song\xce\x00\x01\xd4\xc0\
            \x92\xd4rE\x91\xa4name\xa3OneE\xa3Two\
            \xd4rF\x92\xa4type\xa7content\xa3krc\xda"
            .to_vec();
        let text = "[500,1500]<40,400,0>在<500,700,0>海边\r\n[1000,10]<10,1,0>越界\n\
                    [60012,1200]<0,300,0>Blue <300,400,0>sea\n[120001,20]<0,10,0>曲外";
        entry.extend((text.len() as u16).to_be_bytes());
        entry.extend(text.as_bytes());
        assert!(unpack(&entry[..entry.len() - 1]).is_none());

        // 两个元页中，较新的根经分支页和叶页指向第 4 页的记录。
        let mut db = Cursor::new(vec![0u8; PAGE * 5]);
        let bytes = db.get_mut();
        for (i, page) in bytes.as_chunks_mut::<PAGE>().0.iter_mut().enumerate() {
            page[0] = i as u8;
            if i < 2 {
                page[24..32].copy_from_slice(&[0xde, 0xc0, 0xef, 0xbe, 2, 0, 0, 0]);
                page[48..52].copy_from_slice(&(PAGE as u32).to_le_bytes());
                page[136] = (i * 2) as u8;
                page[152] = (i + 1) as u8;
            } else {
                page[8] = 2;
                page[18] = 1 << (i - 2);
                page[20] = 2;
                page[HEADER] = 64;
            }
        }
        bytes[PAGE * 2 + HEADER + 64] = 3;
        let leaf = &mut bytes[PAGE * 3 + HEADER + 64..];
        leaf[..4].copy_from_slice(&(entry.len() as u32).to_le_bytes());
        leaf[4] = 1;
        leaf[8] = 4;
        leaf[16] = 2;
        let record = &mut bytes[PAGE * 4..];
        record[20] = 1;
        record[HEADER..HEADER + entry.len()].copy_from_slice(&entry);

        let callbacks = Callbacks::new().unwrap();
        let stop = Event::new(true).unwrap();
        let wait = Wait::new(&callbacks, Some(&stop));
        let mut target = Target {
            session_id: 1,
            app_id: "汽水音乐".into(),
            title: "Song".into(),
            artist: "One / Two".into(),
            album: String::new(),
            status: "playing".into(),
            liked: None,
        };
        assert_eq!(
            find(&mut db, &target, 120.01, &wait).unwrap(),
            "[00:00.540]在海边\n[01:00.012]Blue sea\n"
        );
        assert!(find(&mut db, &target, 90., &wait).is_none());
        target.artist = "Other".into();
        assert!(find(&mut db, &target, 120., &wait).is_none());
        target.artist = "One".into();
        target.title = "Wrong".into();
        assert!(find(&mut db, &target, 120., &wait).is_none());
        target.title = "Song".into();
        db.get_mut()[PAGE * 4 + 8] = 3;
        assert!(find(&mut db, &target, 120., &wait).is_none());
        db.get_mut()[PAGE * 4 + 8] = 2;
        stop.signal();
        assert!(find(&mut db, &target, 120., &wait).is_none());
    }
}
