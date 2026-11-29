use chrono::{DateTime, Utc};
use std::io;
use std::io::{Read, Write};
use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub struct FileNode {
    state: RwLock<FileState>,
}

#[derive(Debug)]
struct FileState {
    content: Vec<u8>,
    modified: DateTime<Utc>,
}

impl FileNode {
    pub fn new() -> Self {
        Self {
            state: RwLock::new(FileState {
                content: Vec::new(),
                modified: Utc::now(),
            }),
        }
    }

    pub fn reader(self: &Arc<FileNode>) -> FileReader {
        FileReader::new(Arc::clone(self))
    }

    pub fn writer(self: &Arc<FileNode>) -> FileWriter {
        FileWriter::new(Arc::clone(self))
    }

    pub fn size(&self) -> usize {
        self.state.read().unwrap().content.len()
    }

    pub fn modified(&self) -> DateTime<Utc> {
        self.state.read().unwrap().modified
    }
}

#[derive(Debug)]
pub struct FileWriter {
    file_node: Arc<FileNode>,
}

impl FileWriter {
    fn new(file_node: Arc<FileNode>) -> Self {
        FileWriter { file_node }
    }
}

impl Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.file_node.state.write().unwrap();
        state.modified = Utc::now();
        state.content.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file_node.state.write().unwrap().content.flush()
    }
}

#[derive(Debug)]
pub struct FileReader {
    file_node: Arc<FileNode>,
    offset: usize,
}

impl FileReader {
    fn new(file_node: Arc<FileNode>) -> Self {
        FileReader {
            file_node,
            offset: 0,
        }
    }
}

impl Read for FileReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let content = &self.file_node.state.read().unwrap().content;
        if buf.is_empty() {
            return Ok(0);
        }
        if self.offset >= content.len() {
            buf[0] = 0;
            self.offset += 1;
            return Ok(0);
        }
        let mut slice = &content[self.offset..];
        let bytes_read = slice.read(buf)?;
        self.offset += bytes_read;
        Ok(bytes_read)
    }
}
