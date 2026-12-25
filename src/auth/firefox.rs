//! Firefox keeps its cookies in an ordinary SQLite file. Windows ships SQLite
//! (winsqlite3.dll), so nothing has to be added to read it.
use anyhow::{anyhow, bail, Result};
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    fs,
    path::{Path, PathBuf},
    ptr::null_mut,
    time::SystemTime,
};

#[link(name = "winsqlite3")]
extern "system" {
    fn sqlite3_open_v2(file: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, len: c_int, st: *mut *mut c_void, tail: *mut *const c_char) -> c_int;
    fn sqlite3_step(st: *mut c_void) -> c_int;
    fn sqlite3_column_text(st: *mut c_void, column: c_int) -> *const c_char;
    fn sqlite3_finalize(st: *mut c_void) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
}

const READWRITE: c_int = 2; // needed to read what is still in the write-ahead log
const ROW: c_int = 100;

/// Cookie databases of all profiles, most recently used first.
fn databases() -> Vec<PathBuf> {
    let Some(base) = std::env::var_os("APPDATA") else { return Vec::new() };
    let profiles = PathBuf::from(base).join(r"Mozilla\Firefox\Profiles");
    let mut found: Vec<PathBuf> = fs::read_dir(profiles)
        .into_iter()
        .flatten()
        .flatten()
        .map(|p| p.path().join("cookies.sqlite"))
        .filter(|p| p.exists())
        .collect();
    found.sort_by_key(|p| std::cmp::Reverse(used(p)));
    found
}

fn used(db: &Path) -> Option<SystemTime> {
    [db.to_path_buf(), db.with_extension("sqlite-wal")]
        .iter()
        .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .max()
}

pub fn found() -> bool {
    !databases().is_empty()
}

pub fn changed_since(time: Option<SystemTime>) -> bool {
    databases().first().and_then(|db| used(db)) > time
}

/// The youtube.com cookies of one profile, as a Cookie header.
fn read(db: &Path) -> Result<String> {
    let name = CString::new(db.to_str().ok_or_else(|| anyhow!("unusual profile path"))?)?;
    let sql = c"SELECT name, value FROM moz_cookies \
        WHERE host IN ('.youtube.com', 'music.youtube.com') AND originAttributes = ''";
    let mut pairs = Vec::new();
    // SAFETY: handles come from SQLite and are closed below; column text is
    // copied before the next step.
    unsafe {
        let (mut handle, mut statement) = (null_mut(), null_mut());
        if sqlite3_open_v2(name.as_ptr(), &mut handle, READWRITE, std::ptr::null()) == 0
            && sqlite3_prepare_v2(handle, sql.as_ptr(), -1, &mut statement, null_mut()) == 0
        {
            while sqlite3_step(statement) == ROW {
                let text = |column| {
                    let p = sqlite3_column_text(statement, column);
                    (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
                };
                if let (Some(n), Some(v)) = (text(0), text(1)) {
                    pairs.push((n, v));
                }
            }
        }
        sqlite3_finalize(statement);
        sqlite3_close(handle);
    }
    let has = |n: &str| pairs.iter().any(|(k, _)| k == n);
    if !(has("SAPISID") && has("LOGIN_INFO")) {
        bail!("this Firefox profile is not signed in to YouTube");
    }
    Ok(pairs.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; "))
}

/// Work on a private copy: Firefox may be running and holding its file.
pub fn cookie() -> Result<String> {
    let copy = super::data_dir().join("firefox-copy");
    for db in databases() {
        fs::create_dir_all(&copy)?;
        let target = copy.join("cookies.sqlite");
        fs::copy(&db, &target)?;
        let _ = fs::copy(db.with_extension("sqlite-wal"), target.with_extension("sqlite-wal"));
        let result = read(&target);
        let _ = fs::remove_dir_all(&copy); // no second copy of the cookies stays behind
        if let Ok(cookie) = result {
            return Ok(cookie);
        }
    }
    bail!("Firefox is not installed or not signed in to YouTube Music")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "winsqlite3")]
    extern "system" {
        fn sqlite3_exec(db: *mut c_void, sql: *const c_char, cb: *const c_void, arg: *const c_void, err: *const c_void) -> c_int;
    }

    #[test]
    fn reads_only_youtube_cookies() {
        let db = std::env::temp_dir().join(format!("nocturne-test-{}.sqlite", std::process::id()));
        let _ = fs::remove_file(&db);
        let name = CString::new(db.to_str().unwrap()).unwrap();
        let sql = c"CREATE TABLE moz_cookies(name, value, host, originAttributes);
            INSERT INTO moz_cookies VALUES('SAPISID','a','.youtube.com','');
            INSERT INTO moz_cookies VALUES('LOGIN_INFO','b','.youtube.com','');
            INSERT INTO moz_cookies VALUES('bank','no','.example.com','');
            INSERT INTO moz_cookies VALUES('SID','container','.youtube.com','^userContextId=2');";
        unsafe {
            let mut handle = null_mut();
            assert_eq!(sqlite3_open_v2(name.as_ptr(), &mut handle, 6, std::ptr::null()), 0);
            assert_eq!(sqlite3_exec(handle, sql.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()), 0);
            sqlite3_close(handle);
        }
        assert_eq!(read(&db).unwrap(), "SAPISID=a; LOGIN_INFO=b");
        let _ = fs::remove_file(db);
    }
}
