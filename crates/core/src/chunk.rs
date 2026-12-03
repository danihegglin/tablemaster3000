//! Compact, immutable storage for result rows.
//!
//! Every cell is kept as text inside one contiguous `String` per chunk, with a
//! flat `(start, len)` table next to it. That keeps a million-row result at a
//! handful of allocations instead of one per cell, makes random access O(1)
//! for the virtualized grid, and lets chunks be shared with the UI by `Arc`.

/// Number of rows a driver puts into one chunk before handing it to the UI.
pub const CHUNK_ROWS: usize = 2048;

const NULL: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct CellRef {
    start: u32,
    len: u32,
}

pub struct Chunk {
    ncols: usize,
    text: String,
    cells: Vec<CellRef>,
}

impl Chunk {
    pub fn rows(&self) -> usize {
        if self.ncols == 0 { 0 } else { self.cells.len() / self.ncols }
    }

    pub fn cols(&self) -> usize {
        self.ncols
    }

    /// Returns `None` for SQL NULL.
    #[inline]
    pub fn get(&self, row: usize, col: usize) -> Option<&str> {
        let cell = self.cells[row * self.ncols + col];
        if cell.len == NULL {
            None
        } else {
            let start = cell.start as usize;
            Some(&self.text[start..start + cell.len as usize])
        }
    }

    pub fn byte_size(&self) -> usize {
        self.text.len() + self.cells.len() * std::mem::size_of::<CellRef>()
    }
}

pub struct ChunkBuilder {
    ncols: usize,
    text: String,
    cells: Vec<CellRef>,
}

impl ChunkBuilder {
    pub fn new(ncols: usize) -> Self {
        Self {
            ncols,
            text: String::with_capacity(CHUNK_ROWS * ncols.max(1) * 8),
            cells: Vec::with_capacity(CHUNK_ROWS * ncols),
        }
    }

    #[inline]
    pub fn push(&mut self, value: Option<&str>) {
        match value {
            None => self.cells.push(CellRef { start: 0, len: NULL }),
            Some(v) => {
                let start = self.text.len() as u32;
                self.text.push_str(v);
                self.cells.push(CellRef { start, len: v.len() as u32 });
            }
        }
    }

    pub fn rows(&self) -> usize {
        if self.ncols == 0 { 0 } else { self.cells.len() / self.ncols }
    }

    pub fn is_full(&self) -> bool {
        // Also cut chunks early when they hold a lot of text (wide rows), so
        // offsets always fit in u32 and the UI gets data at a steady pace.
        self.rows() >= CHUNK_ROWS || self.text.len() >= 8 << 20
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Finishes the current chunk and resets the builder for the next one.
    pub fn take(&mut self) -> Chunk {
        let ncols = self.ncols;
        let fresh = ChunkBuilder::new(ncols);
        let done = std::mem::replace(self, fresh);
        debug_assert!(ncols == 0 || done.cells.len() % ncols == 0);
        Chunk { ncols, text: done.text, cells: done.cells }
    }
}
