//! The launcher's texts, one file a language in `texts\` (`key = text` a line), embedded:
//! English and Portuguese (Brazil) complete, the others falling back to English for a key they lack.

/// The launcher's languages: those of the game's own menu (F10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Pt,
    Es,
    Fr,
    De,
    It,
    Pl,
    Ru,
    Tr,
    ZhCn,
    ZhTw,
}

impl Lang {
    pub const ALL: [Lang; 11] = [Lang::En, Lang::Pt, Lang::Es, Lang::Fr, Lang::De, Lang::It, Lang::Pl, Lang::Ru, Lang::Tr, Lang::ZhCn, Lang::ZhTw];

    /// The code kept in `launcher.ini` (`ui_language`) and the file's name in `texts\`.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pt => "pt",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::De => "de",
            Lang::It => "it",
            Lang::Pl => "pl",
            Lang::Ru => "ru",
            Lang::Tr => "tr",
            Lang::ZhCn => "zh-CN",
            Lang::ZhTw => "zh-TW",
        }
    }

    /// The language's own name, for the picker.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Pt => "Português",
            Lang::Es => "Español",
            Lang::Fr => "Français",
            Lang::De => "Deutsch",
            Lang::It => "Italiano",
            Lang::Pl => "Polski",
            Lang::Ru => "Русский",
            Lang::Tr => "Türkçe",
            Lang::ZhCn => "简体中文",
            Lang::ZhTw => "繁體中文",
        }
    }

    /// The language of a code (`pt`, `pt-BR`, `zh-TW`, any case), or `None`.
    pub fn from_code(code: &str) -> Option<Lang> {
        let c = code.trim().to_ascii_lowercase();
        if c == "zh-tw" || c == "zh-hk" || c == "zh-hant" {
            return Some(Lang::ZhTw);
        }
        if c == "zh-cn" || c == "zh" || c == "zh-hans" {
            return Some(Lang::ZhCn);
        }
        let primary = c.split('-').next().unwrap_or("");
        Lang::ALL.into_iter().find(|l| l.code() == primary)
    }

    /// The language of Windows' display language (a LANGID), English where there is none.
    pub fn from_windows(id: u16) -> Lang {
        match id & 0x3ff {
            0x16 => Lang::Pt,
            0x0a => Lang::Es,
            0x0c => Lang::Fr,
            0x07 => Lang::De,
            0x10 => Lang::It,
            0x15 => Lang::Pl,
            0x19 => Lang::Ru,
            0x1f => Lang::Tr,
            // Chinese: Simplified in the PRC and Singapore, Traditional elsewhere.
            0x04 => match id >> 10 {
                0x02 | 0x04 => Lang::ZhCn,
                _ => Lang::ZhTw,
            },
            _ => Lang::En,
        }
    }

    /// The decimal mark: a comma in every language here but English and Chinese.
    pub fn decimal_comma(self) -> bool {
        !matches!(self, Lang::En | Lang::ZhCn | Lang::ZhTw)
    }

    /// What groups thousands (`12,288`, `12.288`, `12 288`).
    pub fn thousands(self) -> char {
        match self {
            Lang::En | Lang::ZhCn | Lang::ZhTw => ',',
            Lang::Fr | Lang::Pl | Lang::Ru => '\u{a0}',
            _ => '.',
        }
    }
}

/// A language's file, embedded.
fn file(lang: Lang) -> &'static str {
    match lang {
        Lang::En => include_str!("../texts/en.txt"),
        Lang::Pt => include_str!("../texts/pt.txt"),
        Lang::Es => include_str!("../texts/es.txt"),
        Lang::Fr => include_str!("../texts/fr.txt"),
        Lang::De => include_str!("../texts/de.txt"),
        Lang::It => include_str!("../texts/it.txt"),
        Lang::Pl => include_str!("../texts/pl.txt"),
        Lang::Ru => include_str!("../texts/ru.txt"),
        Lang::Tr => include_str!("../texts/tr.txt"),
        Lang::ZhCn => include_str!("../texts/zh-CN.txt"),
        Lang::ZhTw => include_str!("../texts/zh-TW.txt"),
    }
}

/// A file's text with its escapes made: `\n` a new line, `\\` a backslash.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A language's texts by key (read once, kept for the run).
fn table(lang: Lang) -> &'static std::collections::HashMap<&'static str, &'static str> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static TABLES: [OnceLock<HashMap<&'static str, &'static str>>; 11] = [const { OnceLock::new() }; 11];
    let i = Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0);
    TABLES[i].get_or_init(|| {
        file(lang)
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .filter_map(|l| l.split_once(" = "))
            .map(|(k, v)| (k.trim(), &*Box::leak(unescape(v).into_boxed_str())))
            .collect()
    })
}

/// The text of `key` in `lang`, else in English, else the key itself (so that a missing one shows).
pub fn text(lang: Lang, key: &str) -> &'static str {
    table(lang)
        .get(key)
        .or_else(|| table(Lang::En).get(key))
        .copied()
        .unwrap_or_else(|| Box::leak(key.to_owned().into_boxed_str()))
}

/// `template` with `{n}` (and `{n:...}`) replaced by `args[n]`, already formatted by the caller.
pub fn fmt(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = &after[..close];
        let index = inner.split(':').next().unwrap_or("");
        match index.parse::<usize>().ok().and_then(|i| args.get(i)) {
            Some(arg) => out.push_str(arg),
            None => {
                out.push('{');
                out.push_str(inner);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_key_and_its_arguments() {
        let en = table(Lang::En);
        let args = |t: &str| {
            let mut v: Vec<String> = t.match_indices('{').filter_map(|(i, _)| t[i + 1..].split('}').next().map(|a| a.split(':').next().unwrap_or("").to_owned())).collect();
            v.sort();
            v
        };
        for lang in Lang::ALL {
            let t = table(lang);
            for (k, v) in t {
                let english = en.get(k).unwrap_or_else(|| panic!("{}: {k} is no English key", lang.code()));
                assert_eq!(args(v), args(english), "{}: {k}'s arguments", lang.code());
            }
            if matches!(lang, Lang::En | Lang::Pt) {
                assert_eq!(t.len(), en.len(), "{}: every key", lang.code());
            }
        }
    }

    #[test]
    fn the_files_are_sorted_and_have_no_key_twice() {
        for lang in Lang::ALL {
            let keys: Vec<&str> = file(lang).lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.split(" = ").next().unwrap_or("")).collect();
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "{}: sorted, once each", lang.code());
        }
    }

    #[test]
    fn every_backslash_is_an_escape() {
        // A lone backslash is eaten (`logs\prepare.log` showed as `logsprepare.log`): a path's
        // is written `\\`.
        for lang in Lang::ALL {
            for line in file(lang).lines().filter(|l| !l.starts_with('#')) {
                let mut chars = line.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        let next = chars.next();
                        assert!(matches!(next, Some('n' | '\\')), "{}: a lone backslash in {line:?}", lang.code());
                    }
                }
            }
        }
    }

    #[test]
    fn a_language_is_found_by_its_code_and_windows_ids() {
        assert_eq!(Lang::from_code("pt-BR"), Some(Lang::Pt));
        assert_eq!(Lang::from_code("zh-TW"), Some(Lang::ZhTw));
        assert_eq!(Lang::from_windows(0x0416), Lang::Pt);
        assert_eq!(Lang::from_windows(0x0804), Lang::ZhCn);
        assert_eq!(Lang::from_windows(0x0404), Lang::ZhTw);
        assert_eq!(Lang::from_windows(0x0c04), Lang::ZhTw);
        assert_eq!(Lang::from_windows(0x0419), Lang::Ru);
        assert_eq!(Lang::from_windows(0x0411), Lang::En);
        assert_eq!(unescape(r"a\nb\\c"), "a\nb\\c");
    }

    #[test]
    fn arguments_take_their_places() {
        assert_eq!(fmt("a {0} b {1:N0} c {2}", &["x", "12"]), "a x b 12 c {2}");
        assert_eq!(text(Lang::En, "no_such_key"), "no_such_key");
    }
}
