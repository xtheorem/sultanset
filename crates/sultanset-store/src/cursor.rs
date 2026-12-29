use super::{Block, Domain, Error, Result, Store};

pub(super) struct Blocks<'a> {
    rows: rusqlite::Rows<'a>,
    domain: Domain,
    remaining: u64,
    // The last accepted prefix, unset until the first row.
    previous: Option<[u8; 128]>,
    failed: bool,
    #[cfg(feature = "metrics")]
    reads: &'a mut u64,
}

impl Store {
    // The caller has checked readiness. For a single scan the outer guard
    // already owns the failure flag. During a paired read, restore the flag
    // independently so a failure on the peer does not disable this store.
    pub(super) fn with_blocks<T, E: From<Error>>(
        &mut self,
        read: impl FnOnce(&mut Blocks<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let outer_guard = self.failed;
        self.failed = true;
        self.flush_block()?;
        let mut stmt = self
            .db
            .prepare("SELECT prefix,data FROM blocks ORDER BY prefix")
            .map_err(Error::from)?;
        let mut blocks = Blocks {
            rows: stmt.query([]).map_err(Error::from)?,
            domain: self.domain,
            remaining: self.count,
            previous: None,
            failed: false,
            #[cfg(feature = "metrics")]
            reads: &mut self.reads,
        };
        let result = read(&mut blocks);
        self.failed = outer_guard || blocks.failed;
        result
    }
}

impl Blocks<'_> {
    // Each block borrows its prefix until the next step of this cursor.
    // Charge slots before exposing a row, and check for missing slots at EOF.
    // Merges and encoders rely on strictly increasing prefixes. The query's
    // ORDER BY cannot rule out equal ones if the table has lost its key or
    // its tree is damaged, so check here for every scan and comparison.
    pub(super) fn next(&mut self) -> Result<Option<Block<&[u8]>>> {
        self.failed = true;
        let Some(row) = self.rows.next()? else {
            if self.remaining != 0 {
                return Err(Error::Corrupt);
            }
            self.failed = false;
            return Ok(None);
        };
        #[cfg(feature = "metrics")]
        {
            *self.reads = self.reads.saturating_add(1);
        }
        let prefix = row.get_ref(0)?.as_blob().map_err(|_| Error::Corrupt)?;
        let data = row.get_ref(1)?.as_blob().map_err(|_| Error::Corrupt)?;
        // Decoding also fixes the prefix length at no more than 128 bytes.
        let block = Block::decode(self.domain, prefix, data)?;
        let n = prefix.len();
        if self
            .previous
            .as_ref()
            .is_some_and(|last| prefix <= &last[..n])
        {
            return Err(Error::Corrupt);
        }
        self.previous.get_or_insert([0; 128])[..n].copy_from_slice(prefix);
        self.remaining = self
            .remaining
            .checked_sub(block.len() as u64)
            .ok_or(Error::Corrupt)?;
        self.failed = false;
        Ok(Some(block))
    }
}
