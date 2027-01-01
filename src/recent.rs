//! Recent PCs shown on the Connect and Use input pages.
//!
//! The list is a small tab-separated file in the per-user data directory. Each line holds the
//! display name, the address (`HOST:PORT`), an optional MAC address (for Wake-on-LAN) and the
//! last-used time in Unix seconds. Malformed lines are ignored when loading.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// File name in the data directory that stores the recent PCs.
pub const RECENT_FILE: &str = "recent_pcs.tsv";
/// Largest number of saved entries.
pub const MAX_RECENT: usize = 8;

/// One remembered PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentPc {
    /// Display name shown in the list.
    pub name: String,
    /// Address as `HOST:PORT` (or a bare host).
    pub address: String,
    /// MAC address formatted as `aa:bb:cc:dd:ee:ff`, when known.
    pub mac: Option<String>,
    /// Last time the PC was used, in Unix seconds (0 when unknown).
    pub last_used: u64,
}

/// Path of the recent PC file under `data_dir`.
pub fn recent_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RECENT_FILE)
}

/// Current time in Unix seconds (0 when the clock is before the epoch).
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Replaces tabs, newlines and other control characters with spaces and trims the ends.
fn clean_field(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| {
            if ch == '\t' || ch == '\n' || ch == '\r' || ch.is_control() {
                ' '
            } else {
                ch
            }
        })
        .collect();
    cleaned.trim().to_owned()
}

/// Loads the recent PCs. Returns an empty list when the file is missing or unreadable; lines
/// without a name/address or with an invalid timestamp are skipped. The result is capped at
/// [`MAX_RECENT`] entries, keeping the first entries in file order.
pub fn load(path: &Path) -> Vec<RecentPc> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut pcs = Vec::new();
    for line in text.lines() {
        if pcs.len() >= MAX_RECENT {
            break;
        }
        let mut fields = line.split('\t');
        let (Some(name), Some(address), Some(mac), Some(last_used)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if fields.next().is_some() {
            continue;
        }
        let name = clean_field(name);
        let address = clean_field(address);
        if name.is_empty() || address.is_empty() {
            continue;
        }
        let Ok(last_used) = last_used.trim().parse::<u64>() else {
            continue;
        };
        let mac = clean_field(mac);
        let mac = if mac.is_empty() { None } else { Some(mac) };
        pcs.push(RecentPc {
            name,
            address,
            mac,
            last_used,
        });
    }
    pcs
}

/// Saves the recent PCs atomically (write to a temporary file in the same directory, then
/// rename over the old file). Creates the parent directory when needed.
pub fn save(path: &Path, pcs: &[RecentPc]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let mut text = String::new();
    for pc in pcs.iter().take(MAX_RECENT) {
        let name = clean_field(&pc.name);
        let address = clean_field(&pc.address);
        if name.is_empty() || address.is_empty() {
            continue;
        }
        let mac = pc.mac.as_deref().map(clean_field).unwrap_or_default();
        text.push_str(&format!("{name}\t{address}\t{mac}\t{}\n", pc.last_used));
    }
    let temp = temp_sibling(path);
    let write_result = (|| {
        let mut file = fs::File::create(&temp)
            .map_err(|e| format!("could not create {}: {e}", temp.display()))?;
        file.write_all(text.as_bytes())
            .map_err(|e| format!("could not write {}: {e}", temp.display()))?;
        Ok::<(), String>(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("could not write {}: {error}", path.display()));
    }
    Ok(())
}

fn temp_sibling(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recent_pcs.tsv".into());
    let temp_name = format!(".{name}.{}.{unique}.tmp", std::process::id());
    match path.parent() {
        Some(parent) => parent.join(temp_name),
        None => PathBuf::from(temp_name),
    }
}

/// Adds or updates `entry` and moves it to the front. An existing entry with the same address
/// keeps its MAC address if the new entry has none. The list is capped at `max` entries, with
/// at least one entry kept.
pub fn add(pcs: &mut Vec<RecentPc>, entry: RecentPc, max: usize) {
    let max = max.max(1);
    if let Some(index) = pcs.iter().position(|pc| pc.address == entry.address) {
        let old = pcs.remove(index);
        let mut updated = entry;
        if updated.mac.is_none() {
            updated.mac = old.mac;
        }
        pcs.insert(0, updated);
    } else {
        pcs.insert(0, entry);
    }
    pcs.truncate(max);
}

/// Removes the entry with `address`, if present.
pub fn remove(pcs: &mut Vec<RecentPc>, address: &str) {
    pcs.retain(|pc| pc.address != address);
}

/// Finds a mutable entry by address.
pub fn find_mut<'a>(pcs: &'a mut [RecentPc], address: &str) -> Option<&'a mut RecentPc> {
    pcs.iter_mut().find(|pc| pc.address == address)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> TempDir {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let unique = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rustunion-recent-{}-{label}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pc(name: &str, address: &str) -> RecentPc {
        RecentPc {
            name: name.into(),
            address: address.into(),
            mac: None,
            last_used: 100,
        }
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = TempDir::new("roundtrip");
        let path = recent_path(&dir.0);
        let pcs = vec![
            RecentPc {
                name: "Stue-PC".into(),
                address: "192.168.1.20:4252".into(),
                mac: Some("aa:bb:cc:dd:ee:ff".into()),
                last_used: 1_700_000_000,
            },
            pc("Kontor", "192.168.1.21:4260"),
        ];
        save(&path, &pcs).unwrap();
        assert_eq!(load(&path), pcs);
        // Saving again replaces the old file.
        save(&path, &pcs[..1]).unwrap();
        assert_eq!(load(&path), pcs[..1]);
    }

    #[test]
    fn load_ignores_malformed_lines_and_caps_entries() {
        let dir = TempDir::new("malformed");
        let path = recent_path(&dir.0);
        let mut text = String::new();
        text.push_str("bad line without tabs\n");
        text.push_str("\t192.168.1.2:4252\t\t1\n");
        text.push_str("No Address\t\t\t1\n");
        text.push_str("Bad Time\t192.168.1.3:4252\t\tnot-a-number\n");
        text.push_str("Too Many\t192.168.1.4:4252\t\t1\textra\n");
        for index in 0..12 {
            text.push_str(&format!("PC {index}\t10.0.0.{index}:4252\t\t{index}\n"));
        }
        fs::write(&path, text).unwrap();
        let pcs = load(&path);
        assert_eq!(pcs.len(), MAX_RECENT);
        assert_eq!(pcs[0].name, "PC 0");
        assert_eq!(pcs[0].address, "10.0.0.0:4252");
        assert_eq!(pcs.last().unwrap().name, "PC 7");
    }

    #[test]
    fn load_missing_file_is_empty() {
        let dir = TempDir::new("missing");
        assert!(load(&recent_path(&dir.0)).is_empty());
    }

    #[test]
    fn save_cleans_control_characters_and_creates_directory() {
        let dir = TempDir::new("clean");
        let nested = dir.0.join("nested").join("dir");
        let path = recent_path(&nested);
        let pcs = vec![RecentPc {
            name: "Min\tPC\nNavn".into(),
            address: "192.168.1.20:4252".into(),
            mac: None,
            last_used: 5,
        }];
        save(&path, &pcs).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Min PC Navn");
        assert_eq!(loaded[0].mac, None);
    }

    #[test]
    fn add_moves_to_front_updates_and_caps() {
        let mut pcs = Vec::new();
        add(&mut pcs, pc("A", "10.0.0.1:4252"), 3);
        add(&mut pcs, pc("B", "10.0.0.2:4252"), 3);
        add(&mut pcs, pc("C", "10.0.0.3:4252"), 3);
        add(&mut pcs, pc("D", "10.0.0.4:4252"), 3);
        assert_eq!(
            pcs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["D", "C", "B"]
        );
        // Updating B moves it to the front and keeps its MAC when the new entry has none.
        if let Some(existing) = find_mut(&mut pcs, "10.0.0.2:4252") {
            existing.mac = Some("aa:bb:cc:dd:ee:ff".into());
        }
        add(
            &mut pcs,
            RecentPc {
                name: "B again".into(),
                address: "10.0.0.2:4252".into(),
                mac: None,
                last_used: 200,
            },
            3,
        );
        assert_eq!(
            pcs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["B again", "D", "C"]
        );
        assert_eq!(pcs[0].mac.as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        // An explicit MAC replaces the old one.
        add(
            &mut pcs,
            RecentPc {
                name: "B".into(),
                address: "10.0.0.2:4252".into(),
                mac: Some("11:22:33:44:55:66".into()),
                last_used: 300,
            },
            3,
        );
        assert_eq!(pcs[0].mac.as_deref(), Some("11:22:33:44:55:66"));
    }

    #[test]
    fn remove_deletes_entry() {
        let mut pcs = vec![pc("A", "10.0.0.1:4252"), pc("B", "10.0.0.2:4252")];
        remove(&mut pcs, "10.0.0.1:4252");
        assert_eq!(pcs, vec![pc("B", "10.0.0.2:4252")]);
        remove(&mut pcs, "10.0.0.9:4252");
        assert_eq!(pcs.len(), 1);
    }

    #[test]
    fn find_mut_returns_matching_entry() {
        let mut pcs = vec![pc("A", "10.0.0.1:4252"), pc("B", "10.0.0.2:4252")];
        find_mut(&mut pcs, "10.0.0.2:4252").unwrap().name = "Changed".into();
        assert_eq!(pcs[1].name, "Changed");
        assert!(find_mut(&mut pcs, "10.0.0.9:4252").is_none());
    }

    #[test]
    fn now_unix_is_after_2020() {
        assert!(now_unix() > 1_577_836_800);
    }
}
