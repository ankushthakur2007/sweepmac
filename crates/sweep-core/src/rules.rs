//! Versioned safety rules: which paths are safe/review/informational to clean.
//! Embedded at compile time via `include_str!` so the app works offline;
//! `~/.sweepmac/rules/safety-rules.json` may override the embedded copy.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    Safe,
    Review,
    Informational,
}

impl Confidence {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "safe" => Some(Self::Safe),
            "review" => Some(Self::Review),
            "informational" => Some(Self::Informational),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Review => "review",
            Self::Informational => "informational",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: String,
    pub bundle_id: Option<String>,
    pub paths: Vec<String>,
    pub confidence: Confidence,
    pub preselected: bool,
    pub reason: String,
    pub protected_descendants: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub version: String,
    rules: Vec<Rule>,
    protected_prefixes: Vec<String>,
    never_preselect_contains: Vec<String>,
    home: Option<PathBuf>,
}

// Minimal JSON value.
#[derive(Debug, Clone)]
enum Jv {
    Null,
    Bool(bool),
    Str(String),
    Num,
    Arr(Vec<Jv>),
    Obj(Vec<(String, Jv)>),
}

struct Parser {
    chars: Vec<char>,
    i: usize,
}

impl Parser {
    fn skip_ws(&mut self) {
        while self.i < self.chars.len() && self.chars[self.i].is_whitespace() {
            self.i += 1;
        }
    }
    fn parse(&mut self) -> Result<Jv, String> {
        self.skip_ws();
        let v = self.parse_val()?;
        self.skip_ws();
        Ok(v)
    }
    fn parse_val(&mut self) -> Result<Jv, String> {
        self.skip_ws();
        if self.i >= self.chars.len() {
            return Err("unexpected eof".into());
        }
        match self.chars[self.i] {
            '{' => self.parse_obj(),
            '[' => self.parse_arr(),
            '"' => Ok(Jv::Str(self.parse_str()?)),
            't' | 'f' => self.parse_bool(),
            'n' => self.parse_null(),
            '-' | '0'..='9' => self.parse_num(),
            c => Err(format!("unexpected char {:?}", c)),
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        if self.chars.get(self.i) != Some(&'"') {
            return Err("expected string".into());
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.chars.len() {
            let c = self.chars[self.i];
            self.i += 1;
            if c == '"' {
                return Ok(out);
            }
            if c == '\\' {
                if self.i >= self.chars.len() {
                    return Err("bad escape".into());
                }
                let e = self.chars[self.i];
                self.i += 1;
                match e {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        if self.i + 4 > self.chars.len() {
                            return Err("bad unicode escape".into());
                        }
                        let hex: String = self.chars[self.i..self.i + 4].iter().collect();
                        self.i += 4;
                        let cp =
                            u32::from_str_radix(&hex, 16).map_err(|_| "bad hex".to_string())?;
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                    _ => return Err("unknown escape".into()),
                }
            } else {
                out.push(c);
            }
        }
        Err("unterminated string".into())
    }
    fn parse_obj(&mut self) -> Result<Jv, String> {
        if self.chars.get(self.i) != Some(&'{') {
            return Err("expected object".into());
        }
        self.i += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.chars.get(self.i) == Some(&'}') {
            self.i += 1;
            return Ok(Jv::Obj(items));
        }
        loop {
            self.skip_ws();
            let key = self.parse_str()?;
            self.skip_ws();
            if self.chars.get(self.i) != Some(&':') {
                return Err("expected colon".into());
            }
            self.i += 1;
            let val = self.parse_val()?;
            items.push((key, val));
            self.skip_ws();
            match self.chars.get(self.i) {
                Some(&',') => {
                    self.i += 1;
                }
                Some(&'}') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected , or }".into()),
            }
        }
        Ok(Jv::Obj(items))
    }
    fn parse_arr(&mut self) -> Result<Jv, String> {
        if self.chars.get(self.i) != Some(&'[') {
            return Err("expected array".into());
        }
        self.i += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.chars.get(self.i) == Some(&']') {
            self.i += 1;
            return Ok(Jv::Arr(items));
        }
        loop {
            let v = self.parse_val()?;
            items.push(v);
            self.skip_ws();
            match self.chars.get(self.i) {
                Some(&',') => {
                    self.i += 1;
                }
                Some(&']') => {
                    self.i += 1;
                    break;
                }
                _ => return Err("expected , or ]".into()),
            }
        }
        Ok(Jv::Arr(items))
    }
    fn parse_bool(&mut self) -> Result<Jv, String> {
        if self.chars[self.i..].starts_with(&['t', 'r', 'u', 'e']) {
            self.i += 4;
            Ok(Jv::Bool(true))
        } else if self.chars[self.i..].starts_with(&['f', 'a', 'l', 's', 'e']) {
            self.i += 5;
            Ok(Jv::Bool(false))
        } else {
            Err("bad bool".into())
        }
    }
    fn parse_null(&mut self) -> Result<Jv, String> {
        if self.chars[self.i..].starts_with(&['n', 'u', 'l', 'l']) {
            self.i += 4;
            Ok(Jv::Null)
        } else {
            Err("bad null".into())
        }
    }
    fn parse_num(&mut self) -> Result<Jv, String> {
        let start = self.i;
        while self.i < self.chars.len()
            && (self.chars[self.i].is_ascii_digit()
                || self.chars[self.i] == '.'
                || self.chars[self.i] == '-'
                || self.chars[self.i] == '+'
                || self.chars[self.i] == 'e'
                || self.chars[self.i] == 'E')
        {
            self.i += 1;
        }
        let s: String = self.chars[start..self.i].iter().collect();
        let _ = s.parse::<f64>().map_err(|_| "bad number".to_string())?;
        Ok(Jv::Num)
    }
}

fn parse_json(s: &str) -> Result<Jv, String> {
    let mut p = Parser {
        chars: s.chars().collect(),
        i: 0,
    };
    p.parse()
}

fn obj_get<'a>(obj: &'a [(String, Jv)], key: &str) -> Option<&'a Jv> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn as_str(v: &Jv) -> Option<String> {
    if let Jv::Str(s) = v {
        Some(s.clone())
    } else {
        None
    }
}

fn as_bool(v: &Jv) -> Option<bool> {
    if let Jv::Bool(b) = v {
        Some(*b)
    } else {
        None
    }
}

fn as_arr(v: &Jv) -> Option<&Vec<Jv>> {
    if let Jv::Arr(a) = v {
        Some(a)
    } else {
        None
    }
}

fn as_str_vec(v: &Jv) -> Vec<String> {
    as_arr(v)
        .map(|a| a.iter().filter_map(as_str).collect())
        .unwrap_or_default()
}

impl Rules {
    pub fn from_str(s: &str) -> Result<Self, String> {
        let v = parse_json(s)?;
        let obj = match v {
            Jv::Obj(o) => o,
            _ => return Err("root not object".into()),
        };
        let version = obj_get(&obj, "version")
            .and_then(as_str)
            .unwrap_or_else(|| "1.0".to_string());
        let protected_prefixes = obj_get(&obj, "protected_prefixes")
            .map(as_str_vec)
            .unwrap_or_default();
        let never_preselect_contains = obj_get(&obj, "never_preselect_contains")
            .map(as_str_vec)
            .unwrap_or_default();
        let mut rules = Vec::new();
        if let Some(Jv::Arr(arr)) = obj_get(&obj, "rules") {
            for r in arr {
                if let Jv::Obj(o) = r {
                    let id = obj_get(o, "id").and_then(as_str).unwrap_or_default();
                    let bundle_id = obj_get(o, "bundle_id").and_then(as_str);
                    let paths = obj_get(o, "paths").map(as_str_vec).unwrap_or_default();
                    let confidence = obj_get(o, "confidence")
                        .and_then(as_str)
                        .and_then(|s| Confidence::from_str(&s))
                        .unwrap_or(Confidence::Informational);
                    let preselected = obj_get(o, "preselected").and_then(as_bool).unwrap_or(false);
                    let reason = obj_get(o, "reason").and_then(as_str).unwrap_or_default();
                    let protected_descendants = obj_get(o, "protected_descendants")
                        .map(as_str_vec)
                        .unwrap_or_default();
                    rules.push(Rule {
                        id,
                        bundle_id,
                        paths,
                        confidence,
                        preselected,
                        reason,
                        protected_descendants,
                    });
                }
            }
        }
        Ok(Self {
            version,
            rules,
            protected_prefixes,
            never_preselect_contains,
            home: None,
        })
    }

    pub fn load() -> Self {
        if let Some(p) = Self::override_path() {
            if let Ok(s) = std::fs::read_to_string(&p) {
                if let Ok(r) = Self::from_str(&s) {
                    return r;
                }
            }
        }
        Self::from_str(include_str!("../../../rules/safety-rules.json")).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        if let Ok(s) = std::fs::read_to_string(path) {
            if let Ok(r) = Self::from_str(&s) {
                return r;
            }
        }
        Self::default()
    }

    fn override_path() -> Option<PathBuf> {
        crate::home().map(|h| h.join(".sweepmac/rules/safety-rules.json"))
    }

    pub fn with_home(mut self, home: PathBuf) -> Self {
        self.home = Some(home);
        self
    }

    fn expand(&self, raw: &str, home: &Option<PathBuf>) -> String {
        let h = home
            .as_ref()
            .or(self.home.as_ref())
            .cloned()
            .or_else(crate::home);
        if let Some(h) = h {
            if raw == "~" {
                return h.to_string_lossy().into_owned();
            }
            if let Some(rest) = raw.strip_prefix("~/") {
                return h.join(rest).to_string_lossy().into_owned();
            }
        }
        raw.to_string()
    }

    fn norm_path(p: &Path) -> String {
        let s = p.to_string_lossy().into_owned();
        if s.len() > 1 {
            s.trim_end_matches('/').to_string()
        } else {
            s
        }
    }

    fn is_under(path: &str, base: &str) -> bool {
        let p = if path.len() > 1 {
            path.trim_end_matches('/')
        } else {
            path
        };
        let b = if base.len() > 1 {
            base.trim_end_matches('/')
        } else {
            base
        };
        p == b || p.starts_with(&format!("{}/", b))
    }

    pub fn is_safe(&self, path: &Path) -> bool {
        self.is_safe_with_home(path, &self.home)
    }

    pub fn is_safe_with_home(&self, path: &Path, home: &Option<PathBuf>) -> bool {
        let p = Self::norm_path(path);
        // protected prefixes
        for pref in &self.protected_prefixes {
            let exp = self.expand(pref, home);
            if Self::is_under(&p, &exp) {
                return false;
            }
        }
        // protected descendants per rule
        for rule in &self.rules {
            for d in &rule.protected_descendants {
                let exp = self.expand(d, home);
                if Self::is_under(&p, &exp) {
                    return false;
                }
            }
        }
        true
    }

    pub fn confidence(&self, path: &Path) -> Option<Confidence> {
        self.confidence_with_home(path, &None)
    }

    pub fn confidence_with_home(&self, path: &Path, home: &Option<PathBuf>) -> Option<Confidence> {
        let h = home.clone().or(self.home.clone());
        let p = Self::norm_path(path);
        for rule in &self.rules {
            for raw in &rule.paths {
                let base = self.expand(raw, &h);
                if Self::is_under(&p, &base) {
                    return Some(rule.confidence);
                }
            }
        }
        None
    }

    pub fn reason(&self, path: &Path) -> Option<&str> {
        self.reason_with_home(path, &None)
    }

    pub fn reason_with_home(&self, path: &Path, home: &Option<PathBuf>) -> Option<&str> {
        let h = home.clone().or(self.home.clone());
        let p = Self::norm_path(path);
        for rule in &self.rules {
            for raw in &rule.paths {
                let base = self.expand(raw, &h);
                if Self::is_under(&p, &base) {
                    return Some(&rule.reason);
                }
            }
        }
        None
    }

    pub fn version_str(&self) -> &str {
        &self.version
    }

    pub fn rules_count(&self) -> usize {
        self.rules.len()
    }

    #[allow(dead_code)]
    pub fn never_preselect(&self, id_or_bundle: &str) -> bool {
        self.never_preselect_contains
            .iter()
            .any(|s| id_or_bundle.contains(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmpdir() -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d = std::env::temp_dir().join(format!("sweep-rules-{}-{}", std::process::id(), n));
        fs::create_dir_all(&d).unwrap();
        d
    }

    const EMBEDDED: &str = include_str!("../../../rules/safety-rules.json");

    #[test]
    fn version_parses() {
        let r = Rules::from_str(EMBEDDED).unwrap();
        assert_eq!(r.version, "1.0");
        assert!(r.rules_count() >= 15);
    }

    #[test]
    fn confidence_safe_for_known_cache() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        let p = home.join("Library/Caches/com.google.Chrome/Cache_Data/foo");
        assert_eq!(r.confidence(&p), Some(Confidence::Safe));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn confidence_review_for_mail() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        let p = home.join("Library/Mail Downloads/attachment.zip");
        assert_eq!(r.confidence(&p), Some(Confidence::Review));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn confidence_none_for_unknown() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        let p = home.join("random/unknown/path");
        assert_eq!(r.confidence(&p), None);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn is_safe_false_for_protected_prefixes() {
        let r = Rules::from_str(EMBEDDED).unwrap();
        assert!(!r.is_safe(Path::new("/System/Library/Caches/foo")));
        assert!(!r.is_safe(Path::new("/usr/bin/x")));
        assert!(!r.is_safe(Path::new("/private/etc")));
        assert!(r.is_safe(Path::new("/tmp/foo")));
    }

    #[test]
    fn load_from_temp_file() {
        let d = tmpdir();
        let f = d.join("safety-rules.json");
        fs::write(&f, EMBEDDED).unwrap();
        let r = Rules::load_from(&f);
        assert_eq!(r.version, "1.0");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reason_returns_some() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        let p = home.join("Library/Caches/com.google.Chrome/x");
        assert!(r.reason(&p).is_some());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn override_path_loads() {
        // ensure load() doesn't panic even if no home
        let _ = Rules::load();
    }

    // ---- safety-rule invariants on the shipped rules file ----

    fn raw_rules(s: &str) -> Vec<Rule> {
        Rules::from_str(s).unwrap().rules
    }

    #[test]
    fn embedded_rule_ids_are_unique_and_nonempty() {
        let rules = raw_rules(EMBEDDED);
        let mut ids: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        assert!(ids.iter().all(|i| !i.is_empty()));
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n, "duplicate rule id");
    }

    #[test]
    fn embedded_only_safe_rules_are_preselected() {
        for r in raw_rules(EMBEDDED) {
            if r.preselected {
                assert_eq!(
                    r.confidence,
                    Confidence::Safe,
                    "{} preselected but not safe",
                    r.id
                );
            }
            if r.confidence != Confidence::Safe {
                assert!(
                    !r.preselected,
                    "{} is {:?} but preselected",
                    r.id, r.confidence
                );
            }
        }
    }

    #[test]
    fn embedded_every_rule_has_paths_and_reason() {
        for r in raw_rules(EMBEDDED) {
            assert!(!r.paths.is_empty(), "{} has no paths", r.id);
            assert!(!r.reason.trim().is_empty(), "{} has no reason", r.id);
        }
    }

    #[test]
    fn embedded_rule_paths_are_home_relative_or_absolute() {
        for r in raw_rules(EMBEDDED) {
            for p in &r.paths {
                assert!(p.starts_with("~/") || p.starts_with('/'), "{}: {p}", r.id);
                assert!(!p.contains(".."), "{}: {p} has ..", r.id);
            }
        }
    }

    #[test]
    fn embedded_no_rule_targets_a_protected_prefix() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        for rule in &r.rules {
            for raw in &rule.paths {
                let p = PathBuf::from(r.expand(raw, &None));
                assert!(
                    r.is_safe(&p),
                    "rule {} path {raw} is under a protected prefix",
                    rule.id
                );
            }
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn embedded_protects_core_system_roots() {
        let r = Rules::from_str(EMBEDDED).unwrap();
        for p in [
            "/System",
            "/System/Library/CoreServices",
            "/private/var/folders/x",
            "/bin/sh",
            "/sbin/launchd",
            "/usr",
            "/usr/local/bin/brew",
            "/var/db/receipts",
            "/dev/null",
            "/Volumes/External/file",
        ] {
            assert!(!r.is_safe(Path::new(p)), "{p} must be protected");
        }
    }

    #[test]
    fn embedded_never_preselects_apple_bundles() {
        let r = Rules::from_str(EMBEDDED).unwrap();
        assert!(r.never_preselect("com.apple.Safari"));
        assert!(r.never_preselect("com.apple.mail"));
        assert!(!r.never_preselect("com.google.Chrome"));
    }

    #[test]
    fn embedded_review_rules_cover_risky_data() {
        let home = tmpdir();
        let r = Rules::from_str(EMBEDDED).unwrap().with_home(home.clone());
        let docker = home.join("Library/Containers/com.docker.docker/Data/vms/0/disk.raw");
        assert_eq!(r.confidence(&docker), Some(Confidence::Review));
        assert_eq!(
            r.confidence(Path::new("/Library/Caches/com.apple.x")),
            Some(Confidence::Review)
        );
        let _ = fs::remove_dir_all(&home);
    }

    // ---- matching semantics ----

    const SMALL: &str = r#"{
        "version": "2.3",
        "rules": [
            {"id": "app", "paths": ["~/Library/Caches/App"], "confidence": "SAFE",
             "preselected": true, "reason": "app cache",
             "protected_descendants": ["~/Library/Caches/App/keep"]},
            {"id": "weird", "paths": ["~/x"], "confidence": "nonsense"},
            {"id": "tilde", "paths": ["~"], "confidence": "review", "reason": "home"}
        ],
        "protected_prefixes": ["/Protected/", "~/Precious"],
        "never_preselect_contains": ["com.apple."]
    }"#;

    #[test]
    fn prefix_match_respects_path_boundaries() {
        let r = Rules::from_str(SMALL)
            .unwrap()
            .with_home(PathBuf::from("/h"));
        assert!(!r.is_safe(Path::new("/Protected")));
        assert!(!r.is_safe(Path::new("/Protected/")));
        assert!(!r.is_safe(Path::new("/Protected/a/b")));
        assert!(
            r.is_safe(Path::new("/ProtectedX")),
            "sibling with shared prefix is not protected"
        );
        assert!(r.is_safe(Path::new("/Protecte")));
    }

    #[test]
    fn protected_prefix_with_tilde_expands_to_home() {
        let r = Rules::from_str(SMALL)
            .unwrap()
            .with_home(PathBuf::from("/h"));
        assert!(!r.is_safe(Path::new("/h/Precious")));
        assert!(!r.is_safe(Path::new("/h/Precious/photo.jpg")));
        assert!(r.is_safe(Path::new("/h/PreciousNot")));
        // Explicit home argument wins over the stored one.
        assert!(r.is_safe_with_home(Path::new("/h/Precious"), &Some(PathBuf::from("/other"))));
        assert!(!r.is_safe_with_home(Path::new("/other/Precious"), &Some(PathBuf::from("/other"))));
    }

    #[test]
    fn protected_descendants_block_inside_a_safe_rule() {
        let r = Rules::from_str(SMALL)
            .unwrap()
            .with_home(PathBuf::from("/h"));
        let cache = Path::new("/h/Library/Caches/App/tmp");
        let keep = Path::new("/h/Library/Caches/App/keep/state.db");
        assert!(r.is_safe(cache));
        assert!(!r.is_safe(keep));
        assert!(!r.is_safe(Path::new("/h/Library/Caches/App/keep")));
        // Confidence still reports the owning rule; is_safe is the veto.
        assert_eq!(r.confidence(keep), Some(Confidence::Safe));
    }

    #[test]
    fn confidence_parse_is_case_insensitive_and_defaults_informational() {
        assert_eq!(Confidence::from_str("Safe"), Some(Confidence::Safe));
        assert_eq!(Confidence::from_str("REVIEW"), Some(Confidence::Review));
        assert_eq!(Confidence::from_str("bogus"), None);
        for c in [
            Confidence::Safe,
            Confidence::Review,
            Confidence::Informational,
        ] {
            assert_eq!(Confidence::from_str(c.as_str()), Some(c));
        }
        let r = Rules::from_str(SMALL)
            .unwrap()
            .with_home(PathBuf::from("/h"));
        assert_eq!(
            r.confidence(Path::new("/h/x/y")),
            Some(Confidence::Informational)
        );
        assert_eq!(r.version_str(), "2.3");
        assert_eq!(r.rules_count(), 3);
    }

    #[test]
    fn first_matching_rule_wins_and_trailing_slash_ignored() {
        let r = Rules::from_str(SMALL)
            .unwrap()
            .with_home(PathBuf::from("/h"));
        // "app" is listed before the catch-all "~" rule.
        assert_eq!(
            r.reason(Path::new("/h/Library/Caches/App/")),
            Some("app cache")
        );
        assert_eq!(r.reason(Path::new("/h/Documents")), Some("home"));
        assert_eq!(r.confidence(Path::new("/h")), Some(Confidence::Review));
        assert_eq!(r.confidence(Path::new("/elsewhere")), None);
    }

    #[test]
    fn missing_fields_take_conservative_defaults() {
        let r = Rules::from_str(r#"{"rules":[{"id":"bare"}]}"#).unwrap();
        assert_eq!(r.version, "1.0");
        let rule = &r.rules[0];
        assert!(!rule.preselected, "preselected defaults to false");
        assert_eq!(rule.confidence, Confidence::Informational);
        assert!(rule.paths.is_empty());
    }

    #[test]
    fn malformed_json_is_rejected() {
        for bad in [
            "",
            "[]",
            "\"str\"",
            "{",
            r#"{"rules": [}"#,
            r#"{"a" 1}"#,
            r#"{"a": "unterminated}"#,
            r#"{"a": tru}"#,
            r#"{"a": "\q"}"#,
        ] {
            assert!(Rules::from_str(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn json_parser_handles_escapes_numbers_and_null() {
        let r = Rules::from_str(
            r#"{"version":"v\"1\"\u00e9","n":-1.5e3,"z":null,"rules":[
                {"id":"e","paths":["/a\/b"],"reason":"tab\tnew\nline"}]}"#,
        )
        .unwrap();
        assert_eq!(r.version, "v\"1\"é");
        assert_eq!(r.rules[0].paths, vec!["/a/b".to_string()]);
        assert_eq!(r.rules[0].reason, "tab\tnew\nline");
    }

    #[test]
    fn load_from_bad_or_missing_file_falls_back_to_empty_rules() {
        let d = tmpdir();
        let f = d.join("bad.json");
        fs::write(&f, "{not json").unwrap();
        let r = Rules::load_from(&f);
        assert_eq!(r.rules_count(), 0);
        assert_eq!(Rules::load_from(&d.join("missing.json")).rules_count(), 0);
        let _ = fs::remove_dir_all(&d);
    }
}
