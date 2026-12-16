use std::{collections::HashMap, sync::LazyLock};

static READINGS: LazyLock<HashMap<char, &'static str>> = LazyLock::new(|| {
    include_str!("../../../../assets/launcher/pinyin.tsv")
        .lines()
        .map(|line| {
            let (hex, readings) = line.split_once('\t').expect("Unihan reading row");
            let code = u32::from_str_radix(hex, 16).expect("Unihan code point");
            (char::from_u32(code).expect("Unihan scalar"), readings)
        })
        .collect()
});

pub struct Name {
    pub folded: String,
    tokens: Vec<Token>,
}

struct Token {
    letter: char,
    readings: Option<&'static str>,
    word_start: bool,
}

impl Name {
    pub fn new(name: &str) -> Self {
        let folded = name.to_lowercase();
        let mut previous_latin = false;
        let mut tokens = Vec::new();
        for letter in folded.chars() {
            let latin = letter.is_ascii_lowercase();
            if !letter.is_whitespace() {
                tokens.push(Token {
                    letter,
                    readings: if letter.is_ascii() {
                        None
                    } else {
                        READINGS.get(&letter).copied()
                    },
                    word_start: !latin || !previous_latin,
                });
            }
            previous_latin = latin;
        }
        Self { folded, tokens }
    }

    pub fn score(&self, query: &str) -> Option<u8> {
        let direct = self.folded.find(query);
        if direct == Some(0) {
            return Some(100);
        }
        let phonetic = query.is_ascii();
        if phonetic
            && (self.phonetic(query, true, true, false) || self.phonetic(query, true, true, true))
        {
            return Some(90);
        }
        if direct.is_some() {
            return Some(70);
        }
        if phonetic && self.phonetic(query, false, true, false) {
            return Some(60);
        }
        if phonetic
            && (self.phonetic(query, true, false, false) || self.phonetic(query, true, false, true))
        {
            return Some(45);
        }
        if phonetic && self.phonetic(query, false, false, false) {
            return Some(35);
        }
        let mut letters = self.folded.chars();
        (query.chars().count() > 1
            && query
                .chars()
                .all(|letter| letters.any(|value| value == letter)))
        .then_some(10)
    }

    fn phonetic(&self, query: &str, initials: bool, prefix: bool, words: bool) -> bool {
        // Each reachable offset is shared by all readings that matched that much of the query.
        let mut reachable = vec![false; query.len()];
        let mut next = reachable.clone();
        for (index, token) in self
            .tokens
            .iter()
            .filter(|token| !words || token.word_start)
            .enumerate()
        {
            next.fill(false);
            reachable[0] = index == 0 || !prefix;
            let mut buffer = [0_u8; 4];
            let fallback: &str = token.letter.encode_utf8(&mut buffer);
            let readings = token
                .readings
                .into_iter()
                .flat_map(|readings| readings.split(','))
                .chain(token.readings.is_none().then_some(fallback));
            for reading in readings {
                let reading = if initials {
                    &reading.as_bytes()[..1]
                } else {
                    reading.as_bytes()
                };
                for (offset, _) in reachable
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(_, matched)| *matched)
                {
                    let pending = &query.as_bytes()[offset..];
                    let starts = if offset == 0 && !prefix {
                        reading.len()
                    } else {
                        1
                    };
                    for start in 0..starts {
                        let choice = &reading[start..];
                        if choice.starts_with(pending) {
                            return true;
                        }
                        if pending.starts_with(choice) {
                            next[offset + choice.len()] = true;
                        }
                    }
                }
            }
            std::mem::swap(&mut reachable, &mut next);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::Name;

    #[test]
    fn initials_and_alternate_readings_match_without_losing_literal_priority() {
        let text = Name::new("重庆输入法");
        assert_eq!(text.score("重庆"), Some(100));
        assert_eq!(text.score("cqsr"), Some(90));
        assert_eq!(text.score("chongqingshuru"), Some(60));
        assert_eq!(text.score("zhongqingshuru"), Some(60));
        assert_eq!(text.score("qingshuru"), Some(35));
        assert_eq!(text.score("zongxiiii"), None);
        assert_eq!(Name::new("Visual Studio").score("vs"), Some(90));
        assert_eq!(Name::new("Tools, Inc.").score("invalid"), None);
    }
}
