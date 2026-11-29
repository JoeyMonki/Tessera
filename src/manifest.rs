use std::fs;
use std::path::{Path, PathBuf};

/// Parsed `tessera.toml` project manifest (zero-dependency pure Rust).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub src_dir: String,
    pub out_dir: String,
    pub target: String,
    pub emit_contracts: bool,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            name: "tessera-app".into(),
            version: "0.1.0".into(),
            src_dir: "src".into(),
            out_dir: "dist".into(),
            target: "rust".into(),
            emit_contracts: true,
        }
    }
}

impl Manifest {
    pub fn load_from_dir(dir: &Path) -> Option<Self> {
        let p = dir.join("tessera.toml");
        let text = fs::read_to_string(p).ok()?;
        Some(Self::parse(&text))
    }

    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                match key {
                    "name" => m.name = val.to_string(),
                    "version" => m.version = val.to_string(),
                    "src" | "src_dir" => m.src_dir = val.to_string(),
                    "out_dir" => m.out_dir = val.to_string(),
                    "target" => m.target = val.to_string(),
                    "emit_contracts" => m.emit_contracts = val == "true",
                    _ => {}
                }
            }
        }
        m
    }

    pub fn resolve_src_path(&self, dir: &Path) -> PathBuf {
        let candidate = dir.join(&self.src_dir);
        if candidate.exists() {
            candidate
        } else {
            dir.to_path_buf()
        }
    }
}

/// Scaffold a fresh, AI-ready Tessera v1.0 project (`tessera init <dir>`).
pub fn init_project(dir: &Path, name_override: Option<&str>) -> Result<Vec<PathBuf>, String> {
    let pkg_name = name_override
        .map(|s| s.to_string())
        .or_else(|| {
            dir.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_lowercase().replace(' ', "_"))
        })
        .unwrap_or_else(|| "my_tessera_app".into());

    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("Failed to create `{}`: {}", src_dir.display(), e))?;

    let manifest_path = dir.join("tessera.toml");
    let manifest_content = format!(
        "[package]\n\
         name = {:?}\n\
         version = \"0.1.0\"\n\
         src = \"src\"\n\
         \n\
         [build]\n\
         target = \"rust\"\n\
         out_dir = \"dist\"\n\
         emit_contracts = true\n",
        pkg_name
    );

    let main_tsr_path = src_dir.join("main.tsr");
    let main_tsr_content = format!(
        "module {}.main\n\
         \n\
         pub type Item = record {{\n\
           name: String,\n\
           price_cents: Int,\n\
           active: Bool,\n\
         }} where price_cents >= 0\n\
         \n\
         @intent \"Compute total price of all active items (example: lambda + List.filter + List.fold)\"\n\
         pub fn active_total(items: List<Item>) -> Int\n\
           ensures(total) {{\n\
             total >= 0\n\
           }}\n\
         {{\n\
           let active = List.filter(items: items, pred: fn(i) => i.active)\n\
           let total = List.fold(items: active, init: 0, f: fn(acc, i) => acc + i.price_cents)\n\
           return total\n\
         }}\n\
         tests {{\n\
           case \"sums only active item prices\" {{\n\
             let cart = [\n\
               Item {{ name: \"book\", price_cents: 1200, active: true }},\n\
               Item {{ name: \"expired\", price_cents: 9900, active: false }},\n\
               Item {{ name: \"pen\", price_cents: 300, active: true }},\n\
             ]\n\
             expect active_total(cart) == 1500\n\
           }}\n\
         }}\n",
        pkg_name.replace('-', "_")
    );

    let mcp_path = dir.join(".mcp.json");
    let mcp_content = "{\n  \"mcpServers\": {\n    \"tessera\": {\n      \"command\": \"tessera\",\n      \"args\": [\"mcp\", \"--root\", \".\"]\n    }\n  }\n}\n";

    let gitignore_path = dir.join(".gitignore");
    let gitignore_content = "/dist\n.tessera/\n";

    fs::write(&manifest_path, manifest_content)
        .map_err(|e| format!("Failed to write manifest: {}", e))?;
    fs::write(&main_tsr_path, main_tsr_content)
        .map_err(|e| format!("Failed to write main.tsr: {}", e))?;
    fs::write(&mcp_path, mcp_content)
        .map_err(|e| format!("Failed to write .mcp.json: {}", e))?;
    fs::write(&gitignore_path, gitignore_content)
        .map_err(|e| format!("Failed to write .gitignore: {}", e))?;

    Ok(vec![manifest_path, main_tsr_path, mcp_path, gitignore_path])
}
