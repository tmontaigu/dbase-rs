use byteorder::{BigEndian, LittleEndian, ReadBytesExt};
use std::io::{Read, Seek, SeekFrom};

/// The different types of Memo file structure there seem to exist
#[derive(Debug, PartialEq, Copy, Clone)]
pub(crate) enum MemoFileType {
    DbaseMemo,
    DbaseMemo4,
    FoxBaseMemo,
}

impl MemoFileType {
    pub(crate) const fn extension(self) -> &'static str {
        match self {
            MemoFileType::DbaseMemo | MemoFileType::DbaseMemo4 => "dbt",
            MemoFileType::FoxBaseMemo => "fpt",
        }
    }
}

/// Although there are different memo file type with each a different
/// header organisation, we use the same struct internally
#[derive(Debug, Copy, Clone)]
pub(crate) struct MemoHeader {
    block_size: u32,
}

impl MemoHeader {
    pub(crate) fn read_from<R: Read>(
        src: &mut R,
        memo_type: MemoFileType,
    ) -> std::io::Result<Self> {
        let _next_available_block_index = src.read_u32::<LittleEndian>()?;
        let block_size = match memo_type {
            MemoFileType::DbaseMemo | MemoFileType::DbaseMemo4 => {
                match src.read_u16::<LittleEndian>()? {
                    0 => 512,
                    v => u32::from(v),
                }
            }
            MemoFileType::FoxBaseMemo => {
                let _ = src.read_u16::<BigEndian>();
                u32::from(src.read_u16::<BigEndian>()?)
            }
        };

        Ok(Self { block_size })
    }
}

/// Struct that knows how to read data from a memo source
#[derive(Debug, Clone)]
pub(crate) struct MemoReader<T> {
    memo_file_type: MemoFileType,
    header: MemoHeader,
    source: T,
    internal_buffer: Vec<u8>,
}

impl<T: Read + Seek> MemoReader<T> {
    pub(crate) fn new(memo_type: MemoFileType, mut src: T) -> std::io::Result<Self> {
        let header = MemoHeader::read_from(&mut src, memo_type)?;
        let internal_buffer = vec![0u8; header.block_size as usize];
        Ok(Self {
            memo_file_type: memo_type,
            header,
            source: src,
            internal_buffer,
        })
    }

    pub(crate) fn read_data_at(&mut self, index: u32) -> std::io::Result<&[u8]> {
        let byte_offset = index * self.header.block_size;
        self.source.seek(SeekFrom::Start(u64::from(byte_offset)))?;

        match self.memo_file_type {
            MemoFileType::FoxBaseMemo => {
                let _type = self.source.read_u32::<BigEndian>()?;
                let length = self.source.read_u32::<BigEndian>()?;
                if length as usize > self.internal_buffer.len() {
                    self.internal_buffer.resize(length as usize, 0);
                }
                let buf_slice = &mut self.internal_buffer[..length as usize];
                self.source.read_exact(buf_slice)?;
                match buf_slice.iter().position(|b| *b == 0) {
                    Some(pos) => Ok(&buf_slice[..pos]),
                    None => Ok(buf_slice),
                }
            }
            MemoFileType::DbaseMemo4 => {
                let _ = self.source.read_u32::<LittleEndian>()?;
                let length = self.source.read_u32::<LittleEndian>()?;
                if length as usize > self.internal_buffer.len() {
                    self.internal_buffer.resize(length as usize, 0);
                }
                self.source
                    .read_exact(&mut self.internal_buffer[..length as usize])?;
                match self.internal_buffer[..length as usize]
                    .iter()
                    .position(|b| *b == 0x1F)
                {
                    Some(pos) => Ok(&self.internal_buffer[..pos]),
                    None => Ok(&self.internal_buffer[..length as usize]),
                }
            }
            MemoFileType::DbaseMemo => {
                // There is no length, the memo goes on over as many blocks as needed
                // until the terminator (or the end of the file, for the last memo)
                let block_size = u64::from(self.header.block_size);
                self.internal_buffer.clear();
                loop {
                    let block_start = self.internal_buffer.len();
                    let num_read = self
                        .source
                        .by_ref()
                        .take(block_size)
                        .read_to_end(&mut self.internal_buffer)?;
                    if let Some(pos) = self.internal_buffer[block_start..]
                        .iter()
                        .position(|b| *b == 0x1A)
                    {
                        return Ok(&self.internal_buffer[..block_start + pos]);
                    }
                    if (num_read as u64) < block_size {
                        return Ok(&self.internal_buffer);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::io::Cursor;

    const BLOCK_SIZE: usize = 512;

    /// Creates a dBase III memo file, returns it with the block index of each memo
    fn create_dbase3_memo_file(memos: &[Vec<u8>]) -> (Vec<u8>, Vec<u32>) {
        let mut file = vec![0u8; BLOCK_SIZE];
        let mut indices = vec![];
        for memo in memos {
            indices.push((file.len() / BLOCK_SIZE) as u32);
            file.extend_from_slice(memo);
            file.extend_from_slice(&[0x1A, 0x1A]);
            file.resize(file.len().next_multiple_of(BLOCK_SIZE), 0);
        }
        (file, indices)
    }

    #[test]
    fn test_read_dbase3_memo_of_any_length() {
        let memos = [0, 1, 509, 510, 511, 512, 513, 1023, 1024, 1025, 5000, 3]
            .map(|len| (0..len).map(|i| b'a' + (i % 26) as u8).collect::<Vec<u8>>());
        let (file, indices) = create_dbase3_memo_file(&memos);

        let mut reader = MemoReader::new(MemoFileType::DbaseMemo, Cursor::new(file)).unwrap();
        for (memo, index) in memos.iter().zip(indices) {
            assert_eq!(reader.read_data_at(index).unwrap(), memo);
        }
    }

    #[test]
    fn test_read_dbase3_last_memo_without_terminator() {
        let (mut file, indices) = create_dbase3_memo_file(&[vec![b'a'; 600], vec![b'b'; 600]]);
        file.truncate(indices[1] as usize * BLOCK_SIZE + 600);

        let mut reader = MemoReader::new(MemoFileType::DbaseMemo, Cursor::new(file)).unwrap();
        assert_eq!(reader.read_data_at(indices[0]).unwrap(), [b'a'; 600]);
        assert_eq!(reader.read_data_at(indices[1]).unwrap(), [b'b'; 600]);
    }
}
