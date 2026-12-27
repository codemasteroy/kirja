//! Templates of the user's own reports: in the ledger, and as files that move between ledgers.

use chrono::Utc;
use kirja_core::{CheckedTemplate, DomainError, ReportTemplate, ReportTemplateRow};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{LedgerStore, StorageError};

/// The largest template file. A template of the largest size fits, also with letters that take
/// several bytes.
pub const MAX_TEMPLATE_BYTES: usize = 1024 * 1024;
const FILE_VERSION: u32 = 1;

/// A saved template in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportTemplateInfo {
    pub id: String,
    pub name: String,
}

/// The JSON of a template, in a file and in the ledger.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateFile {
    /// Tells what the file is, and the version of its format.
    kirja_report_template: u32,
    name: String,
    rows: Vec<ReportTemplateRow>,
}

/// Reads a template that may come from someone else.
pub fn parse_report_template(json: &[u8]) -> Result<CheckedTemplate, StorageError> {
    if json.len() > MAX_TEMPLATE_BYTES {
        return Err(StorageError::NotAReportTemplate(
            "tiedosto on liian suuri".into(),
        ));
    }
    // Some editors add a byte order mark.
    let json = json.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(json);
    let not_a_template = |e: serde_json::Error| StorageError::NotAReportTemplate(e.to_string());
    // The version comes first: a newer format can have fields that this one doesn't know.
    #[derive(Deserialize)]
    struct Version {
        kirja_report_template: u32,
    }
    let version: Version = serde_json::from_slice(json).map_err(not_a_template)?;
    if version.kirja_report_template > FILE_VERSION {
        return Err(StorageError::NewerReportTemplate);
    }
    let file: TemplateFile = serde_json::from_slice(json).map_err(not_a_template)?;
    let template = ReportTemplate {
        name: file.name,
        rows: file.rows,
    };
    Ok(template.checked()?)
}

/// The template as a file, see [`parse_report_template`].
pub fn report_template_json(template: &CheckedTemplate) -> Result<String, StorageError> {
    let ReportTemplate { name, rows } = template.template().clone();
    let file = TemplateFile {
        kirja_report_template: FILE_VERSION,
        name,
        rows,
    };
    serde_json::to_string_pretty(&file).map_err(|e| StorageError::CorruptedData(e.to_string()))
}

impl LedgerStore {
    /// The saved templates by name. None in a ledger of an older version that is opened read-only.
    pub fn list_report_templates(&self) -> Result<Vec<ReportTemplateInfo>, StorageError> {
        if !self.has_table("report_templates")? {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .connection()
            .prepare("SELECT id, name FROM report_templates ORDER BY name COLLATE NOCASE, name")?;
        let templates = stmt.query_map([], |r| {
            Ok(ReportTemplateInfo {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?;
        Ok(templates.collect::<Result<_, _>>()?)
    }

    /// The template with the id or the name `given`, and its id.
    pub fn get_report_template(
        &self,
        given: &str,
    ) -> Result<(String, CheckedTemplate), StorageError> {
        let not_found = || StorageError::NotFound(format!("Raporttipohjaa '{given}'"));
        if !self.has_table("report_templates")? {
            return Err(not_found());
        }
        // A larger one can only come from another program, and is not read into memory.
        let (id, definition): (String, Option<String>) = self
            .connection()
            .query_row(
                "SELECT id, CASE WHEN octet_length(definition) <= ?2 THEN definition END
                 FROM report_templates WHERE id = ?1 OR name = ?1 ORDER BY id = ?1 DESC LIMIT 1",
                params![given, MAX_TEMPLATE_BYTES as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(not_found)?;
        let template = definition
            .ok_or_else(|| StorageError::CorruptedData("raporttipohja on liian suuri".into()))
            .and_then(|json| parse_report_template(json.as_bytes()))?;
        Ok((id, template))
    }

    /// Saves a new template, or replaces the one with `id`. Two can't have the same name.
    pub fn save_report_template(
        &self,
        id: Option<&str>,
        template: &CheckedTemplate,
    ) -> Result<ReportTemplateInfo, StorageError> {
        let name = &template.template().name;
        let definition = report_template_json(template)?;
        let now = Utc::now().to_rfc3339();
        let (id, changed) = match id {
            Some(id) => (
                id.to_string(),
                self.connection().execute(
                    "UPDATE report_templates SET name = ?2, definition = ?3, updated_at = ?4
                     WHERE id = ?1",
                    params![id, name, definition, now],
                ),
            ),
            None => {
                let id = format!("rt-{}", Uuid::new_v4());
                let changed = self.connection().execute(
                    "INSERT INTO report_templates (id, name, definition, updated_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id, name, definition, now],
                );
                (id, changed)
            }
        };
        let changed = changed.map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => {
                DomainError::InvalidReportTemplate(format!(
                    "Raporttipohja '{name}' on jo olemassa. Vaihda toisen nimi tai poista vanha."
                ))
                .into()
            }
            _ => StorageError::from(e),
        })?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!("Raporttipohjaa '{id}'")));
        }
        Ok(ReportTemplateInfo {
            id,
            name: name.clone(),
        })
    }

    pub fn delete_report_template(&self, id: &str) -> Result<(), StorageError> {
        let deleted = self
            .connection()
            .execute("DELETE FROM report_templates WHERE id = ?1", [id])?;
        if deleted == 0 {
            return Err(StorageError::NotFound(format!("Raporttipohjaa '{id}'")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::LATEST_SCHEMA_VERSION;
    use crate::InitLedgerParams;
    use kirja_core::TemplateKind;
    use std::path::Path;

    const JSON: &str = r#"{ "kirja_report_template": 1, "name": "Kuukausi", "rows": [
        { "name": "Myynti", "source": "accounts", "items": "3000 - 3999" },
        { "name": "Vero", "source": "vat", "items": "ALV255", "turn_sign": true },
        { "name": "Yhteensä", "source": "rows", "items": "1-2" } ] }"#;

    fn template(name: &str) -> CheckedTemplate {
        parse_report_template(JSON.replace("Kuukausi", name).as_bytes()).unwrap()
    }

    fn ledger(path: &Path) -> LedgerStore {
        let params = InitLedgerParams {
            org_name: "Esimerkki Oy".into(),
            business_id: None,
            domicile: None,
            template: TemplateKind::Liikekirjuri,
            fiscal_year_name: "2026".into(),
            fiscal_year_start: "2026-01-01".parse().unwrap(),
            fiscal_year_end: "2026-12-31".parse().unwrap(),
        };
        LedgerStore::create(path, params).unwrap()
    }

    #[test]
    fn templates_are_saved_renamed_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let store = ledger(&dir.path().join("a.kirja"));
        let month = store
            .save_report_template(None, &template("Kuukausi"))
            .unwrap();
        let year = store
            .save_report_template(None, &template("Vuosi"))
            .unwrap();
        assert_eq!(
            store.list_report_templates().unwrap(),
            [month.clone(), year.clone()]
        );
        for given in [&month.id, &month.name] {
            let found = store.get_report_template(given).unwrap();
            assert_eq!(found, (month.id.clone(), template("Kuukausi")));
        }
        // A new or renamed template never replaces another one.
        for id in [None, Some(year.id.as_str())] {
            let error = store
                .save_report_template(id, &template("Kuukausi"))
                .unwrap_err();
            assert!(
                error.to_string().contains("'Kuukausi' on jo olemassa"),
                "{error}"
            );
        }
        assert_eq!(
            store.get_report_template(&year.id).unwrap().1,
            template("Vuosi")
        );
        store
            .save_report_template(Some(&year.id), &template("Vuosi 2"))
            .unwrap();
        store.delete_report_template(&month.id).unwrap();
        let left = store.list_report_templates().unwrap();
        assert_eq!((left.len(), left[0].name.as_str()), (1, "Vuosi 2"));
        for result in [
            store.delete_report_template(&month.id),
            store.get_report_template("Kuukausi").map(|_| ()),
            store
                .save_report_template(Some(&month.id), &template("x"))
                .map(|_| ()),
        ] {
            assert!(matches!(result, Err(StorageError::NotFound(_))));
        }
        assert!(store.verify_integrity().unwrap().ok);
    }

    #[test]
    fn a_file_has_the_same_template_again() {
        let json = report_template_json(&template("Kuukausi")).unwrap();
        assert!(json.contains("\"items\": \"3000-3999\""), "{json}");
        assert_eq!(
            parse_report_template(json.as_bytes()).unwrap(),
            template("Kuukausi")
        );
        let with_mark = format!("\u{FEFF}{json}");
        assert!(parse_report_template(with_mark.as_bytes()).is_ok());
    }

    #[test]
    fn files_that_are_not_templates_are_refused() {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let deep = JSON.replace("\"Kuukausi\"", &deep);
        for (json, reason) in [
            (String::new(), "ei ole raporttipohja"),
            ("{}".into(), "ei ole raporttipohja"),
            (deep, "ei ole raporttipohja"),
            (" ".repeat(MAX_TEMPLATE_BYTES + 1), "liian suuri"),
            (JSON.replace("\"vat\"", "\"sql\""), "ei ole raporttipohja"),
            (JSON.replace("turn_sign", "turn_sing"), "turn_sing"),
            (JSON.replace(": 1,", ": 2, \"new\": 1,"), "uudemmalla"),
            (JSON.replace("1-2", "1-3"), "vain sitä ylempiä"),
        ] {
            let error = parse_report_template(json.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }

    #[test]
    fn a_bad_template_inside_a_ledger_is_refused_and_the_others_work() {
        let dir = tempfile::tempdir().unwrap();
        let store = ledger(&dir.path().join("a.kirja"));
        store
            .save_report_template(None, &template("Kuukausi"))
            .unwrap();
        for (name, definition) in [
            ("suuri", "zeroblob(200000000)"),
            ("rikki", "'{'"),
            (
                "kehä",
                r#"'{"kirja_report_template":1,"name":"a","rows":[{"name":"a","source":"rows","items":"1"}]}'"#,
            ),
        ] {
            let sql = format!("INSERT INTO report_templates VALUES (?1, ?1, {definition}, '')");
            store.connection().execute(&sql, [name]).unwrap();
            assert!(store.get_report_template(name).is_err(), "{name}");
        }
        assert_eq!(store.list_report_templates().unwrap().len(), 4);
        assert!(store.get_report_template("Kuukausi").is_ok());
    }

    #[test]
    fn a_v15_ledger_gets_the_table_and_is_read_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vanha.kirja");
        let store = ledger(&path);
        store
            .connection()
            .execute_batch(
                "DROP TABLE report_templates;
                 DELETE FROM schema_migrations WHERE version >= 16;
                 PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;",
            )
            .unwrap();
        drop(store);

        let before = std::fs::read(&path).unwrap();
        let old = LedgerStore::open_read_only(&path).unwrap();
        assert!(old.list_report_templates().unwrap().is_empty());
        assert!(matches!(
            old.get_report_template("Kuukausi"),
            Err(StorageError::NotFound(_))
        ));
        assert!(old.verify_integrity().unwrap().ok);
        drop(old);
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // Two programs open the file at once.
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| LedgerStore::open(&path).unwrap());
            }
        });
        let store = LedgerStore::open(&path).unwrap();
        let version: i64 = store
            .connection()
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!((version, LATEST_SCHEMA_VERSION), (17, 17));
        let saved = store
            .save_report_template(None, &template("Kuukausi"))
            .unwrap();
        // Running the migrations again keeps the templates.
        crate::migrations::apply_migrations(store.connection()).unwrap();
        assert_eq!(store.list_report_templates().unwrap(), [saved]);
        assert!(store.verify_integrity().unwrap().ok);
    }
}
