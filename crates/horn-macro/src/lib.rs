use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fs;
use std::path::Path;

// ──────────────────────── Error ────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum MacroError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
}

// ──────────────────────── SequenceStep ────────────────────────

/// 序列巨集中的一步。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SequenceStep {
    pub send: String,
    #[serde(alias = "delay")]
    pub delay_ms: u64,
    pub wait_for: Option<String>,
    pub wait_timeout_ms: Option<u64>,
}

// ──────────────────────── Macro data variant structs ────────────────────────

/// Text / Hex 共用的「型別 discriminator」結構。
#[derive(Debug, Clone, PartialEq)]
pub struct TypeDiscriminant {
    pub macro_type: String,
}

/// Text 巨集專用資料（id/name/line_ending/hotkey/group 在 Macro 層級）。
#[derive(Debug, Clone, PartialEq)]
pub struct TextData {
    pub content: String,
}

/// Hex 巨集專用資料。使用 `hex_content` 鍵以與 text 的 `content` 區分。
#[derive(Debug, Clone, PartialEq)]
pub struct HexData {
    pub hex_content: Vec<u8>,
}

// ──────────────────────── MacroType enum ────────────────────────

/// 巨集類型。
/// JSON tag="type", rename_all 成 snake_case → "text" / "hex" / "sequence"。
#[derive(Debug, Clone, PartialEq)]
pub enum MacroType {
    Text(TextData),
    Hex(HexData),
    Sequence { steps: Vec<SequenceStep> },
}

// ── Custom Serialize for each variant. ──

impl Serialize for TextData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        // Variant-level keys.
        map.serialize_entry("type", "text")?;
        map.serialize_entry("content", &self.content)?;
        map.end()
    }
}

impl Serialize for HexData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        // Variant-level keys. Use "hex_content" (not "content") to distinguish from text.
        map.serialize_entry("type", "hex")?;
        map.serialize_entry("hex_content", &self.hex_content)?;
        map.end()
    }
}

impl Serialize for MacroType {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            MacroType::Text(d) => d.serialize(serializer),
            MacroType::Hex(d) => d.serialize(serializer),
            MacroType::Sequence { steps } => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(None)?;
                map.serialize_entry("type", "sequence")?;
                map.serialize_entry("steps", steps)?;
                map.end()
            }
        }
    }
}

// ── Custom Deserialize for each variant struct. ──

impl<'de> Deserialize<'de> for TextData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(deserializer)?;
        if let Some(obj) = v.as_object() {
            let content = obj.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
            Ok(TextData { content })
        } else {
            Err(serde::de::Error::custom("expected object for TextData"))
        }
    }
}

impl<'de> Deserialize<'de> for HexData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(deserializer)?;
        if let Some(obj) = v.as_object() {
            // hex_content is an array of numbers.
            let bytes = obj.get("hex_content").and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|n| n.as_u64()).map(|n| n as u8).collect())
                .unwrap_or_default();
            Ok(HexData { hex_content: bytes })
        } else {
            Err(serde::de::Error::custom("expected object for HexData"))
        }
    }
}

// ──────────────────────── Macro ────────────────────────

/// 單一巨集。
#[derive(Debug, Clone, PartialEq)]
pub struct Macro {
    pub id: String,
    pub name: String,
    pub data: MacroType,
    pub line_ending: Option<String>,
    pub hotkey: Option<String>,
    pub group: Option<String>,
}

impl Serialize for Macro {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        // Top-level common fields.
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("name", &self.name)?;
        // Data discriminator + variant-specific fields.
        match &self.data {
            MacroType::Text(TextData { content }) => {
                map.serialize_entry("type", "text")?;
                map.serialize_entry("content", content)?;
            }
            MacroType::Hex(HexData { hex_content }) => {
                map.serialize_entry("type", "hex")?;
                map.serialize_entry("hex_content", hex_content)?;
            }
            MacroType::Sequence { steps } => {
                map.serialize_entry("type", "sequence")?;
                map.serialize_entry("steps", steps)?;
            }
        }
        // Optional top-level fields.
        if let Some(ref le) = self.line_ending {
            map.serialize_entry("line_ending", le)?;
        }
        if let Some(ref hk) = self.hotkey {
            map.serialize_entry("hotkey", hk)?;
        }
        if let Some(ref g) = self.group {
            map.serialize_entry("group", g)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Macro {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(deserializer)?;
        let obj = v.as_object().ok_or_else(|| {
            serde::de::Error::custom("expected JSON object for Macro")
        })?;

        // Required top-level fields.
        let id = obj.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = obj.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();

        // Optional top-level fields.
        let line_ending = obj.get("line_ending").and_then(|x| x.as_str()).map(String::from);
        let hotkey = obj.get("hotkey").and_then(|x| x.as_str()).map(String::from);
        let group = obj.get("group").and_then(|x| x.as_str()).map(String::from);

        // Determine variant by presence of variant-specific keys.
        // Text: has "content" (string).  Hex: has "hex_content" (array).  Sequence: has "steps" (array of objects).
        let data = if obj.contains_key("steps") {
            // Sequence — parse steps individually from the array.
            let step_arr = obj.get("steps").and_then(|x| x.as_array()).cloned().unwrap_or_default();
            let mut steps: Vec<SequenceStep> = Vec::new();
            for s in &step_arr {
                if let Some(o) = s.as_object() {
                    let send = o.get("send").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let delay_ms = o.get("delay_ms")
                        .or_else(|| o.get("delay"))
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                    let wait_for = o.get("wait_for").and_then(|x| x.as_str()).map(String::from);
                    let wait_timeout_ms = o.get("wait_timeout_ms").and_then(|x| x.as_u64());
                    steps.push(SequenceStep { send, delay_ms, wait_for, wait_timeout_ms });
                }
            }
            MacroType::Sequence { steps }
        } else if obj.contains_key("hex_content") {
            // Hex.
            let bytes = obj.get("hex_content").and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|n| n.as_u64()).map(|n| n as u8).collect())
                .unwrap_or_default();
            MacroType::Hex(HexData { hex_content: bytes })
        } else if obj.contains_key("content") {
            // Text.
            let content = obj.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
            MacroType::Text(TextData { content })
        } else {
            return Err(serde::de::Error::custom("unknown macro type: missing content/hex_content/steps"));
        };

        Ok(Macro { id, name, data, line_ending, hotkey, group })
    }
}

// ──────────────────────── resolve_variables ────────────────────────

/// 將 `${timestamp}` / `${date}` / `${counter}` 取代為實際值。
pub fn resolve_variables(input: &str, counter: u64) -> String {
    let now = Utc::now();
    input
        .replace("${timestamp}", &now.timestamp().to_string())
        .replace("${date}", &now.format("%Y-%m-%d").to_string())
        .replace("${counter}", &counter.to_string())
}

// ──────────────────────── MacroStore ────────────────────────

/// 巨集集合，可序列化 / 反序列化。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MacroStore {
    pub macros: Vec<Macro>,
}

impl MacroStore {
    /// 載入 JSON 檔案；檔案不存在時回傳空 store（不報錯）。
    pub fn load(path: &Path) -> Result<Self, MacroError> {
        if !path.exists() {
            return Ok(MacroStore::default());
        }
        let bytes = fs::read_to_string(path)?;
        let store: MacroStore = serde_json::from_str(&bytes)?;
        Ok(store)
    }

    /// 以 pretty-print JSON 寫入檔案。
    pub fn save(&self, path: &Path) -> Result<(), MacroError> {
        let bytes = serde_json::to_string_pretty(self)?;
        // 確保目錄存在
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
        Ok(())
    }

    /// 依 id 合併；重複 id 以 `other` 的版本覆蓋。
    pub fn import_merge(&mut self, other: MacroStore) {
        for m in other.macros {
            if let Some(existing) = self.macros.iter_mut().find(|e| e.id == m.id) {
                *existing = m;
            } else {
                self.macros.push(m);
            }
        }
    }

    /// 整個取代現有內容。
    pub fn import_overwrite(&mut self, other: MacroStore) {
        self.macros = other.macros;
    }
}

// ──────────────────────── Tests ────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── 1. Text Macro round-trip ──

    #[test]
    fn test_text_macro_roundtrip() {
        let original = Macro {
            id: "a1".into(),
            name: "重啟服務".into(),
            data: MacroType::Text(TextData {
                content: "systemctl restart myservice\n".into(),
            }),
            line_ending: Some("\n".into()),
            hotkey: Some("Ctrl+F1".into()),
            group: Some("常用指令".into()),
        };
        let json = serde_json::to_string_pretty(&original).unwrap();
        println!("text JSON:\n{}", json);
        let restored: Macro = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, original);
        // Verify flat JSON with top-level type field.
        assert!(json.contains("\"type\": \"text\"") || json.contains("\"type\":\"text\""));
    }

    // ── 2. Hex Macro round-trip ──

    #[test]
    fn test_hex_macro_roundtrip() {
        let hex_data = vec![0x48, 0x65, 0x6c, 0x6c, 0x6f]; // "Hello"
        let original = Macro {
            id: "b2".into(),
            name: "發送 HEX".into(),
            data: MacroType::Hex(HexData {
                hex_content: hex_data.clone(),
            }),
            line_ending: Some("\r\n".into()),
            hotkey: None,
            group: None,
        };
        let json = serde_json::to_string_pretty(&original).unwrap();
        println!("hex JSON:\n{}", json);
        let restored: Macro = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, original);
        // Verify hex bytes preserved.
        if let MacroType::Hex(HexData { hex_content }) = &restored.data {
            assert_eq!(*hex_content, hex_data);
        } else {
            panic!("expected Hex variant after round-trip");
        }
        assert!(json.contains("\"type\": \"hex\"") || json.contains("\"type\":\"hex\""));
    }

    // ── 3. Sequence Macro round-trip ──

    #[test]
    fn test_sequence_macro_roundtrip() {
        let steps = vec![
            SequenceStep {
                send: "ls -la\n".into(),
                delay_ms: 100,
                wait_for: Some("OK".to_string()),
                wait_timeout_ms: Some(5000),
            },
            SequenceStep {
                send: "echo done\n".into(),
                delay_ms: 50,
                wait_for: None,
                wait_timeout_ms: None,
            },
        ];
        let original = Macro {
            id: "c3".into(),
            name: "互動序列".into(),
            data: MacroType::Sequence { steps: steps.clone() },
            line_ending: Some("\n".into()),
            hotkey: Some("Ctrl+F2".into()),
            group: Some("互動指令".into()),
        };
        let json = serde_json::to_string_pretty(&original).unwrap();
        println!("sequence JSON:\n{}", json);
        let restored: Macro = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, original);
        if let MacroType::Sequence { steps: ref rs } = &restored.data {
            assert_eq!(rs, &steps);
        } else {
            panic!("expected Sequence variant after round-trip");
        }
        assert!(json.contains("\"type\": \"sequence\"") || json.contains("\"type\":\"sequence\""));
    }

    // ── 4. resolve_variables — all three placeholders ──

    #[test]
    fn test_resolve_variables_all() {
        let now = Utc::now();
        let ts = now.timestamp().to_string();
        let date_str = now.format("%Y-%m-%d").to_string();
        let input = "echo ${timestamp} ${date} counter=${counter}".to_string();
        let output = resolve_variables(&input, 42);
        assert!(output.contains(&ts));
        assert!(output.contains(&date_str));
        assert!(output.contains("counter=42"));
    }

    // ── 5. resolve_variables — no placeholders ──

    #[test]
    fn test_resolve_variables_no_placeholders() {
        let input = "plain text without vars";
        let output = resolve_variables(input, 0);
        assert_eq!(output, input);
    }

    // ── 6. MacroStore load non-existent file ──

    #[test]
    fn test_load_nonexistent_returns_empty() {
        let store = MacroStore::load(Path::new("/nonexistent/path/macro.json"));
        assert!(store.is_ok());
        assert!(store.unwrap().macros.is_empty());
    }

    // ── 7. MacroStore save + load round-trip ──

    #[test]
    fn test_save_load_roundtrip() {
        let dir = std::env::temp_dir().join("horn_macro_test");
        let path = dir.join("macros.json");
        let original = MacroStore {
            macros: vec![Macro {
                id: "r1".into(),
                name: "存檔測試".into(),
                data: MacroType::Text(TextData {
                    content: "test content\n".into(),
                }),
                line_ending: Some("\n".into()),
                hotkey: None,
                group: None,
            }],
        };
        original.save(&path).unwrap();
        let loaded = MacroStore::load(&path).unwrap();
        assert_eq!(loaded, original);
        // Cleanup
        let _ = fs::remove_dir_all(&dir);
    }

    // ── 8. import_merge — overwrite duplicate, keep unique ──

    #[test]
    fn test_import_merge() {
        let store = MacroStore {
            macros: vec![
                Macro {
                    id: "a".into(), name: "舊版 A".into(),
                    data: MacroType::Text(TextData { content: "old a\n".into() }),
                    line_ending: Some("\n".into()), hotkey: None, group: None,
                },
                Macro {
                    id: "b".into(), name: "獨有 B".into(),
                    data: MacroType::Text(TextData { content: "content b\n".into() }),
                    line_ending: Some("\n".into()), hotkey: None, group: None,
                },
            ],
        };
        let other = MacroStore {
            macros: vec![Macro {
                id: "a".into(), name: "新版 A".into(),
                data: MacroType::Text(TextData { content: "new a\n".into() }),
                line_ending: Some("\n".into()), hotkey: None, group: None,
            }],
        };

        let mut merged = store;
        merged.import_merge(other);
        assert_eq!(merged.macros.len(), 2);
        assert_eq!(
            merged.macros.iter().find(|m| m.id == "a").unwrap().name,
            "新版 A"
        );
        assert_eq!(
            merged.macros.iter().find(|m| m.id == "b").unwrap().name,
            "獨有 B"
        );
    }

    // ── 9. import_overwrite — full replacement ──

    #[test]
    fn test_import_overwrite() {
        let store = MacroStore {
            macros: vec![Macro {
                id: "x".into(), name: "保留的 X".into(),
                data: MacroType::Text(TextData { content: "keep\n".into() }),
                line_ending: Some("\n".into()), hotkey: None, group: None,
            }],
        };
        let other = MacroStore {
            macros: vec![
                Macro {
                    id: "y".into(), name: "新版 Y".into(),
                    data: MacroType::Text(TextData { content: "new y\n".into() }),
                    line_ending: Some("\n".into()), hotkey: None, group: None,
                },
                Macro {
                    id: "z".into(), name: "新版 Z".into(),
                    data: MacroType::Text(TextData { content: "new z\n".into() }),
                    line_ending: Some("\n".into()), hotkey: None, group: None,
                },
            ],
        };

        let mut overwritten = store;
        overwritten.import_overwrite(other);
        assert_eq!(overwritten.macros.len(), 2);
        assert!(!overwritten.macros.iter().any(|m| m.id == "x"));
    }
}
