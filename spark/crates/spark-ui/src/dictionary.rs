use icu_normalizer::ComposingNormalizer;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

// Preserve the initial result count and retained history from Pane's dictionary UI.
const RESULTS: usize = 10;
const HISTORY: i64 = 100;

#[derive(Clone)]
pub struct Entry {
    pub id: i64,
    pub word: String,
    pub phonetic: String,
    pub translation: String,
    pub definition: String,
}

pub fn path(data: &Path) -> PathBuf {
    data.join("DictionaryData").join("ecdict.sqlite")
}

fn open(path: &Path) -> crate::storage::Result<Connection> {
    if !path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            crate::i18n::tr(
                "尚未安装 ECDICT，请先导入离线词库再查询单词。",
                "ECDICT is missing. Import the offline dictionary to look up words.",
            ),
        )
        .into());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF")?;
    let schema: String = db.query_row(
        "SELECT value FROM metadata WHERE key='schemaVersion'",
        [],
        |row| row.get(0),
    )?;
    if schema != "1" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported ECDICT schema").into());
    }
    Ok(db)
}

pub fn find(path: &Path, input: &str) -> crate::storage::Result<Vec<Entry>> {
    let normalizer = ComposingNormalizer::new_nfkc();
    let term = normalizer.normalize(input).trim().to_lowercase();
    if term.is_empty() {
        return Ok(Vec::new());
    }
    let database = open(path)?;
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let upper = format!("{term}\u{ffff}");
    let queries = [
        "SELECT e.id,e.word,e.phonetic,e.translation,e.definition FROM entries e
            WHERE e.normalized=?1 ORDER BY e.rank LIMIT ?2",
        "SELECT DISTINCT e.id,e.word,e.phonetic,e.translation,e.definition FROM forms f
            JOIN entries e ON e.id=f.entry_id WHERE f.form=?1 ORDER BY e.rank LIMIT ?2",
        "SELECT e.id,e.word,e.phonetic,e.translation,e.definition FROM entries e
            WHERE e.normalized>=?1 AND e.normalized<?3 ORDER BY e.rank,e.normalized LIMIT ?2",
    ];
    for (index, sql) in queries.into_iter().enumerate() {
        let mut statement = database.prepare(sql)?;
        let limit = RESULTS as i64;
        let arguments: &[&dyn rusqlite::ToSql] = if index == 2 {
            &[&term, &limit, &upper]
        } else {
            &[&term, &limit]
        };
        for value in statement.query_map(arguments, entry)? {
            let value = value?;
            if seen.insert(value.id) {
                entries.push(value);
                if entries.len() == RESULTS {
                    return Ok(entries);
                }
            }
        }
    }
    Ok(entries)
}

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        word: row.get(1)?,
        phonetic: row.get(2)?,
        translation: row.get::<_, String>(3)?.replace("\\n", "\n"),
        definition: row.get::<_, String>(4)?.replace("\\n", "\n"),
    })
}

pub fn import(data: &Path, source: &Path) -> crate::storage::Result<()> {
    let destination = path(data);
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("The dictionary directory is unavailable"))?;
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    if source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        extract_sqlite_from_zip(source, staged.as_file_mut())?;
    } else {
        io::copy(&mut std::fs::File::open(source)?, staged.as_file_mut())?;
    }
    staged.as_file().sync_all()?;
    let database = open(staged.path())?;
    database.prepare("SELECT id,word,phonetic,translation,definition FROM entries")?;
    database.prepare("SELECT form,entry_id FROM forms")?;
    if database.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))? != "ok" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ECDICT failed the integrity check",
        )
        .into());
    }
    drop(database);
    staged.persist(destination)?;
    Ok(())
}

/// Extracts `ecdict.sqlite` (or the first `.sqlite`/`.db` entry) from a standard ZIP archive
/// using the central directory so data descriptors and Stored/Deflate entries both work cleanly.
fn extract_sqlite_from_zip(zip_path: &Path, out: &mut std::fs::File) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(zip_path)?;
    let len = file.metadata()?.len();
    if len < 22 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP archive is too small",
        ));
    }
    let tail_len = len.min(65_557) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;
    let eocd_pos = (0..=tail_len - 22)
        .rev()
        .find(|&i| &tail[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Missing ZIP end-of-central-directory",
            )
        })?;
    let cd_entries = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]) as u64;
    file.seek(SeekFrom::Start(cd_offset))?;
    for _ in 0..cd_entries {
        let mut hdr = [0u8; 46];
        file.read_exact(&mut hdr)?;
        if &hdr[0..4] != b"PK\x01\x02" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid ZIP central directory header",
            ));
        }
        let method = u16::from_le_bytes([hdr[10], hdr[11]]);
        let comp_size = u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]) as u64;
        let name_len = u16::from_le_bytes([hdr[28], hdr[29]]) as usize;
        let extra_len = u16::from_le_bytes([hdr[30], hdr[31]]) as usize;
        let comment_len = u16::from_le_bytes([hdr[32], hdr[33]]) as usize;
        let local_offset = u32::from_le_bytes([hdr[42], hdr[43], hdr[44], hdr[45]]) as u64;
        let mut name_buf = vec![0u8; name_len];
        file.read_exact(&mut name_buf)?;
        let name = String::from_utf8_lossy(&name_buf);
        file.seek(SeekFrom::Current((extra_len + comment_len) as i64))?;
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".sqlite") || lower.ends_with(".db") {
            file.seek(SeekFrom::Start(local_offset))?;
            let mut lhdr = [0u8; 30];
            file.read_exact(&mut lhdr)?;
            if &lhdr[0..4] != b"PK\x03\x04" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid ZIP local header",
                ));
            }
            let l_name = u16::from_le_bytes([lhdr[26], lhdr[27]]) as i64;
            let l_extra = u16::from_le_bytes([lhdr[28], lhdr[29]]) as i64;
            file.seek(SeekFrom::Current(l_name + l_extra))?;
            let mut bounded = file.take(comp_size);
            match method {
                0 => {
                    io::copy(&mut bounded, out)?;
                }
                8 => {
                    let mut decoder = flate2::read::DeflateDecoder::new(bounded);
                    io::copy(&mut decoder, out)?;
                }
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("Unsupported ZIP compression method {other}"),
                    ));
                }
            }
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "No ecdict.sqlite database was found in the ZIP archive",
    ))
}

fn history_db(data: &Path) -> crate::storage::Result<Connection> {
    std::fs::create_dir_all(data)?;
    let db = Connection::open(data.join("dictionary-history.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS dictionary_history (
        word TEXT PRIMARY KEY COLLATE NOCASE, sequence INTEGER NOT NULL
    );",
    )?;
    Ok(db)
}

pub fn history(data: &Path) -> crate::storage::Result<Vec<String>> {
    let db = history_db(data)?;
    let mut query = db.prepare("SELECT word FROM dictionary_history ORDER BY sequence DESC")?;
    Ok(query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn remember(data: &Path, word: &str) -> crate::storage::Result<()> {
    let mut db = history_db(data)?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO dictionary_history(word,sequence)
        SELECT ?1,coalesce(max(sequence),0) + 1 FROM dictionary_history WHERE true
        ON CONFLICT(word) DO UPDATE SET sequence=excluded.sequence",
        [word],
    )?;
    tx.execute(
        "DELETE FROM dictionary_history WHERE word IN
        (SELECT word FROM dictionary_history ORDER BY sequence DESC LIMIT -1 OFFSET ?1)",
        [HISTORY],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn remove_history(data: &Path, word: Option<&str>) -> crate::storage::Result<()> {
    let db = history_db(data)?;
    if let Some(word) = word {
        db.execute("DELETE FROM dictionary_history WHERE word=?1", [word])?;
    } else {
        db.execute("DELETE FROM dictionary_history", [])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_valid_ecdict_sqlite_from_zip_archive() {
        use flate2::{Compression, write::DeflateEncoder};
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let raw_db = dir.path().join("source.sqlite");
        let db = Connection::open(&raw_db).unwrap();
        db.execute_batch(
            "CREATE TABLE metadata (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO metadata VALUES ('schemaVersion', '1');
             CREATE TABLE entries (id INTEGER PRIMARY KEY, word TEXT, normalized TEXT, phonetic TEXT, translation TEXT, definition TEXT, rank INTEGER);
             INSERT INTO entries VALUES (1, 'pane', 'pane', 'pein', '窗格', 'a sheet of glass', 1);
             CREATE TABLE forms (form TEXT, entry_id INTEGER);
             INSERT INTO forms VALUES ('panes', 1);",
        )
        .unwrap();
        drop(db);

        let uncompressed = std::fs::read(&raw_db).unwrap();
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&uncompressed).unwrap();
        let compressed = encoder.finish().unwrap();

        let name = b"DictionaryData/ecdict.sqlite";
        let mut zip = Vec::new();
        let local_offset = 0u32;
        // Local file header
        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&20u16.to_le_bytes()); // version
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&8u16.to_le_bytes()); // deflate
        zip.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        zip.extend_from_slice(&0u32.to_le_bytes()); // crc32
        zip.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(uncompressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        zip.extend_from_slice(name);
        zip.extend_from_slice(&compressed);

        let cd_offset = zip.len() as u32;
        // Central directory header
        zip.extend_from_slice(b"PK\x01\x02");
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(uncompressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&local_offset.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_size = (zip.len() as u32) - cd_offset;

        // End of central directory
        zip.extend_from_slice(b"PK\x05\x06");
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());

        let zip_path = dir.path().join("ecdict.zip");
        std::fs::write(&zip_path, zip).unwrap();
        let data = dir.path().join("data");
        import(&data, &zip_path).unwrap();
        let hits = find(&path(&data), "panes").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].word, "pane");
        assert_eq!(hits[0].translation, "窗格");
    }

    #[test]
    #[ignore = "requires the pinned ECDICT database from the dictionary package"]
    fn real_ecdict_supports_normalized_words_inflections_and_phrases() {
        let dictionary = PathBuf::from(std::env::var_os("PANE_TEST_ECDICT").unwrap());
        let data = tempfile::tempdir().unwrap();
        import(data.path(), &dictionary).unwrap();
        let dictionary = path(data.path());
        let matches = find(&dictionary, "ＡＰＰＬＥ").unwrap();
        assert_eq!(matches[0].word, "apple");
        assert!(!matches[0].translation.is_empty());
        assert!(
            find(&dictionary, "went")
                .unwrap()
                .iter()
                .any(|entry| entry.word == "go")
        );
        assert!(
            find(&dictionary, "in spite of")
                .unwrap()
                .iter()
                .any(|entry| entry.word == "in spite of")
        );
        assert!(find(&dictionary, "paneqzxvnone").unwrap().is_empty());
        remember(data.path(), "apple").unwrap();
        remember(data.path(), "in spite of").unwrap();
        assert_eq!(history(data.path()).unwrap(), ["in spite of", "apple"]);
        remove_history(data.path(), Some("apple")).unwrap();
        assert_eq!(history(data.path()).unwrap(), ["in spite of"]);
    }
}
