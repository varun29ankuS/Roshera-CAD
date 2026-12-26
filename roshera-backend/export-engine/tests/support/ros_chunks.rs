//! A native file taken apart into its chunks and put together again, for the
//! tests that open files no writer of ours would make.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ros_format::{ChunkIndexEntry, FileHeader};
use std::io::Cursor;

pub type Chunks = Vec<(ChunkIndexEntry, Vec<u8>)>;

pub fn taken_apart(bytes: &[u8]) -> (FileHeader, Chunks) {
    let header = FileHeader::read_from(&mut Cursor::new(bytes)).expect("header");
    let mut index = Cursor::new(&bytes[header.index_offset as usize..]);
    let chunks = (0..header.index_entry_count)
        .map(|_| {
            let e = ChunkIndexEntry::read_from(&mut index).expect("entry");
            let data = &bytes[e.offset as usize..][..e.size_on_disk() as usize];
            (e, data.to_vec())
        })
        .collect();
    (header, chunks)
}

/// A file of these chunks with every size, place and sum put right: what
/// someone who knows the format would make.
pub fn put_together(mut header: FileHeader, mut chunks: Chunks) -> Vec<u8> {
    let mut at = 128;
    for (e, data) in &mut chunks {
        e.offset = at;
        e.uncompressed_size = data.len() as u64;
        e.crc32 = ros_format::util::crc32(data);
        if e.chunk_type == *b"PROV" {
            header.ai_chunk_offset = at;
        }
        at += data.len() as u64;
    }
    header.index_offset = at;
    header.index_entry_count = chunks.len() as u32;
    header.file_size = at + 96 * chunks.len() as u64;
    let mut out = Vec::new();
    header.write_to(&mut Cursor::new(&mut out)).expect("header");
    for (_, data) in &chunks {
        out.extend_from_slice(data);
    }
    for (e, _) in &chunks {
        out.extend(e.to_bytes().expect("entry"));
    }
    out
}
