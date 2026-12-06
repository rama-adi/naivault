//! `check`, `ls`, `export` and `upgrade`: one-shot tools over one vault.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use naivault_core as core;
use naivault_core::vault::{
    ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter, ThumbnailSummarySort, Vault,
    WithMetadata,
    nvlhd::{Access, CheckDepth, ReadOps},
};

use crate::args::Tool;
use crate::{expand_home, with_passwords};

/// Runs a tool; returns the process exit code.
pub(crate) fn run(tool: Tool) -> Result<i32, String> {
    match tool {
        Tool::Check {
            vault,
            deep,
            repair,
            passwords,
        } => check(&expand_home(&vault), deep, repair, &passwords),
        Tool::Ls {
            vault,
            categories,
            category,
            search,
            limit,
            passwords,
        } => {
            let vault = open(&expand_home(&vault), &passwords, true)?;
            if categories {
                list_categories(&vault)
            } else {
                list_images(&vault, category.as_deref(), search.as_deref(), limit)
            }
        }
        Tool::Export {
            vault,
            dir,
            strip_metadata,
            passwords,
        } => {
            let vault = open(&expand_home(&vault), &passwords, true)?;
            export(&vault, &expand_home(&dir), strip_metadata)
        }
        Tool::Upgrade {
            vault,
            target,
            passwords,
        } => {
            let legacy = expand_home(&vault);
            let target = target
                .map(|target| expand_home(&target))
                .unwrap_or_else(|| core::vault::legacy::upgraded_path(&legacy));
            upgrade(&legacy, &target, &passwords)?;
            Ok(0)
        }
    }
}

fn open(path: &Path, passwords: &[String], read_only: bool) -> Result<Vault, String> {
    if !path.exists() {
        return Err(format!("no vault file at {}", path.display()));
    }
    if core::vault::legacy::is_legacy_vault(path).unwrap_or(false) {
        return Err(format!(
            "{} is a legacy .naivl vault; run `naivault-headless upgrade {}` first",
            path.display(),
            path.display()
        ));
    }
    let access = if read_only {
        Access::ReadOnly
    } else {
        Access::ReadWrite
    };
    with_passwords(path, passwords, |password| {
        Vault::open_with(path, password, access)
    })
    .map(|(vault, _)| vault)
}

pub(crate) fn upgrade(legacy: &Path, target: &Path, passwords: &[String]) -> Result<(), String> {
    println!("Upgrading {} to {} ...", legacy.display(), target.display());
    let (upgrader, _) = with_passwords(legacy, passwords, |password| {
        core::vault::legacy::Upgrader::open(legacy, password, target)
    })?;
    upgrader
        .run(256, |batch| {
            println!(
                "  {}: {} of {}",
                batch.phase.as_str(),
                batch.processed,
                batch.total
            );
        })
        .map_err(|error| format!("upgrading {}: {error}", legacy.display()))?;
    println!(
        "Done. {} is kept; remove it when you no longer need it.",
        legacy.display()
    );
    Ok(())
}

fn check(path: &Path, deep: bool, repair: bool, passwords: &[String]) -> Result<i32, String> {
    let mut vault = open(path, passwords, !repair)?;
    if repair {
        vault
            .container_mut()
            .repair()
            .map_err(|error| format!("repair failed: {error}"))?;
        println!("Rebuilt the free-space lists.");
    }
    let depth = if deep {
        CheckDepth::Deep
    } else {
        CheckDepth::Quick
    };
    let report = vault
        .container()
        .check(depth)
        .map_err(|error| format!("check failed: {error}"))?;
    println!(
        "{}: {} images{}",
        path.display(),
        report.objects,
        if deep {
            format!(", {} streams read", report.streams_checked)
        } else {
            String::new()
        }
    );
    if report.is_clean() {
        println!("No problems found.");
        return Ok(0);
    }
    for problem in &report.problems {
        println!("problem: {problem}");
    }
    Ok(1)
}

fn list_categories(vault: &Vault) -> Result<i32, String> {
    let categories = vault.load_categories().map_err(|error| error.to_string())?;
    for category in categories {
        println!(
            "{:>6}  {}  {}",
            category.image_count.unwrap_or(0),
            category.id,
            category.title
        );
    }
    Ok(0)
}

fn list_images(
    vault: &Vault,
    category: Option<&str>,
    search: Option<&str>,
    limit: usize,
) -> Result<i32, String> {
    let mut filter = ThumbnailSummaryFilter {
        min_created_at: None,
        sort: ThumbnailSummarySort::Newest,
        category_mode: ThumbnailSummaryCategoryMode::Any,
        category_ids: Vec::new(),
        caption: None,
        search: search.map(str::to_owned),
    };
    if let Some(title) = category {
        let wanted = title.trim().to_lowercase();
        let ids = vault
            .load_categories()
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|c| c.title.trim().to_lowercase() == wanted)
            .map(|c| c.id)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Err(format!("no category titled {title:?}"));
        }
        filter.category_mode = ThumbnailSummaryCategoryMode::SelectedAny;
        filter.category_ids = ids;
    }
    let mut offset = 0;
    let mut shown = 0;
    loop {
        let page_size = if limit == 0 {
            1000
        } else {
            (limit - shown).min(1000)
        };
        let page = vault
            .load_filtered_thumbnail_summary(&filter, page_size, offset, None)
            .map_err(|error| error.to_string())?;
        for item in &page.items {
            let categories = item
                .categories
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "{}  {}  {}{}",
                item.id,
                format_unix(item.created_at),
                item.primary_caption.as_deref().unwrap_or("-"),
                if categories.is_empty() {
                    String::new()
                } else {
                    format!("  [{categories}]")
                }
            );
        }
        shown += page.items.len();
        match page.next_offset {
            Some(next) if limit == 0 || shown < limit => offset = next,
            _ => {
                if shown < page.total {
                    println!("... {} of {} shown (--limit 0 for all)", shown, page.total);
                }
                return Ok(0);
            }
        }
    }
}

/// A category title as a folder name: path separators and control
/// characters replaced, never empty or a dot name.
fn folder_name(title: &str) -> String {
    let cleaned = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect::<String>();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    if cleaned.is_empty() {
        "_".to_owned()
    } else {
        cleaned
    }
}

fn export(vault: &Vault, dir: &Path, strip_metadata: bool) -> Result<i32, String> {
    let categories = vault.load_categories().map_err(|error| error.to_string())?;
    // Two categories may share a title: the later ones get their id appended.
    let mut taken: HashMap<String, usize> = HashMap::new();
    let mut folders: BTreeMap<String, PathBuf> = BTreeMap::new();
    for category in categories.iter().rev() {
        let mut name = folder_name(&category.title);
        let seen = taken.entry(name.to_lowercase()).or_insert(0);
        *seen += 1;
        if *seen > 1 {
            name = format!("{name} ({})", &category.id[..8.min(category.id.len())]);
        }
        folders.insert(category.id.clone(), dir.join(name));
    }
    let uncategorized = dir.join("Uncategorized");
    let with_metadata = if strip_metadata {
        WithMetadata::No
    } else {
        WithMetadata::Yes
    };
    let mut files = 0;
    let images = vault.image_ids().map_err(|error| error.to_string())?;
    for (id, _) in &images {
        let (kind, bytes) = vault
            .export_image(id, with_metadata)
            .map_err(|error| format!("{id}: {error}"))?;
        let ids = vault
            .image_category_ids(id)
            .map_err(|error| error.to_string())?;
        let targets = if ids.is_empty() {
            vec![uncategorized.clone()]
        } else {
            ids.iter().filter_map(|c| folders.get(c).cloned()).collect()
        };
        for folder in targets {
            std::fs::create_dir_all(&folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?;
            let file = folder.join(format!(
                "{id}.{}",
                core::vault::png::file_extension(&kind, &bytes)
            ));
            std::fs::write(&file, &bytes)
                .map_err(|error| format!("{}: {error}", file.display()))?;
            files += 1;
        }
    }
    println!(
        "Exported {} images as {files} files into {}",
        images.len(),
        dir.display()
    );
    Ok(0)
}

/// `YYYY-MM-DD HH:MM` (UTC) for unix seconds.
fn format_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_folder_names() {
        assert_eq!(format_unix(0), "1970-01-01 00:00");
        assert_eq!(format_unix(1_768_478_400), "2026-01-15 12:00");
        assert_eq!(folder_name("a/b: c?"), "a_b_ c_");
        assert_eq!(folder_name(" .. "), "_");
    }

    #[test]
    fn export_writes_one_folder_per_category() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault =
            Vault::create(dir.path().join("v.nvlhd"), core::LockMode::Open, None).unwrap();
        let input = |id: &'static str| core::ImageInput {
            id: Some(id),
            metadata_comment_json: r#"{"prompt":"cat"}"#,
            image_type: "image/png",
            image_bytes: b"not really a png",
            thumbnail_bytes: b"t",
            created_at: Some(1),
        };
        for id in ["a", "b", "c"] {
            vault.insert_image(input(id)).unwrap();
        }
        let favorites = vault.add_category("Favorites").unwrap();
        let twin = vault.add_category("Favorites").unwrap();
        let odd = vault.add_category("x/y").unwrap();
        vault.assign_image_to_category("a", &favorites).unwrap();
        vault.assign_image_to_category("a", &odd).unwrap();
        vault.assign_image_to_category("b", &twin).unwrap();
        let out = dir.path().join("out");
        assert_eq!(export(&vault, &out, false).unwrap(), 0);
        let mut found = Vec::new();
        for entry in walk(&out) {
            found.push(
                entry
                    .strip_prefix(&out)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        found.sort();
        assert_eq!(found.len(), 4);
        assert!(found.contains(&"Favorites/a.png".to_owned()));
        assert!(found.contains(&"x_y/a.png".to_owned()));
        assert!(found.contains(&"Uncategorized/c.png".to_owned()));
        assert!(
            found
                .iter()
                .any(|f| f.starts_with("Favorites (") && f.ends_with("/b.png"))
        );
        assert_eq!(
            std::fs::read(out.join("Uncategorized/c.png")).unwrap(),
            b"not really a png"
        );
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }
}
