//! The language that picks events, as in `tm.event = 'Tx' AND tx.height > 5`.

use std::iter::Peekable;
use std::str::CharIndices;

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use platform_consensus::proto::abci::Event;

/// How a condition compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operator {
    Equal,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Contains,
    Exists,
}

impl Operator {
    /// Whether it asks for what lies on one side of a bound.
    pub(crate) fn is_range(self) -> bool {
        !matches!(self, Self::Equal | Self::Contains | Self::Exists)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Argument {
    None,
    Text(String),
    /// A number, and how it was written.
    Number(f64, String),
    Date(DateTime<Utc>, String),
    Time(DateTime<Utc>, String),
}

/// One condition: an attribute, named after its event's type and its key, against an argument.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Condition {
    pub(crate) tag: String,
    pub(crate) operator: Operator,
    pub(crate) argument: Argument,
}

/// Conditions that all have to hold.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Query {
    pub(crate) conditions: Vec<Condition>,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Tag(String),
    Argument(Argument),
    Operator(Operator),
    And,
}

struct Scanner<'a> {
    text: &'a str,
    letters: Peekable<CharIndices<'a>>,
}

fn is_tag(letter: char) -> bool {
    letter == '.' || letter == '_' || letter.is_alphabetic() || letter.is_numeric()
}

fn read_date(text: &str) -> Option<DateTime<Utc>> {
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    (text.len() == 10).then(|| date.and_time(NaiveTime::MIN).and_utc())
}

fn read_time(text: &str) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(text).ok()?;
    Some(time.with_timezone(&Utc))
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            letters: text.char_indices().peekable(),
        }
    }

    fn position(&mut self) -> usize {
        self.letters
            .peek()
            .map_or(self.text.len(), |(position, _)| *position)
    }

    fn take_while(&mut self, is_part: impl Fn(char) -> bool) -> &'a str {
        let start = self.position();
        while self
            .letters
            .next_if(|(_, letter)| is_part(*letter))
            .is_some()
        {}
        let end = self.position();
        &self.text[start..end]
    }

    fn next_if_is(&mut self, wanted: char) -> bool {
        self.letters
            .next_if(|(_, letter)| *letter == wanted)
            .is_some()
    }

    fn next(&mut self) -> Result<Option<Token>, String> {
        self.take_while(char::is_whitespace);
        let Some((position, letter)) = self.letters.peek().copied() else {
            return Ok(None);
        };
        let token = match letter {
            '0'..='9' => {
                self.take_while(|letter| letter.is_ascii_digit());
                if self.next_if_is('.') {
                    self.take_while(|letter| letter.is_ascii_digit());
                }
                let end = self.position();
                let text = &self.text[position..end];
                let number = text.parse().map_err(|_| format!("{text} is no number"))?;
                Token::Argument(Argument::Number(number, text.to_string()))
            }
            '\'' => {
                self.letters.next();
                let text = self.take_while(|letter| letter != '\'').to_string();
                if !self.next_if_is('\'') {
                    return Err(format!("offset {position}: EOF"));
                }
                Token::Argument(Argument::Text(text))
            }
            '=' => {
                self.letters.next();
                Token::Operator(Operator::Equal)
            }
            '<' | '>' => {
                self.letters.next();
                Token::Operator(match (letter, self.next_if_is('=')) {
                    ('<', false) => Operator::Less,
                    ('<', true) => Operator::LessOrEqual,
                    (_, false) => Operator::Greater,
                    (_, true) => Operator::GreaterOrEqual,
                })
            }
            letter if is_tag(letter) => self.word()?,
            letter => {
                return Err(format!(
                    "offset {position}: invalid input {letter} at offset {}",
                    position + letter.len_utf8()
                ))
            }
        };
        Ok(Some(token))
    }

    fn word(&mut self) -> Result<Token, String> {
        let word = self.take_while(is_tag);
        let position = self.position();
        Ok(match word {
            "TIME" if self.next_if_is(' ') => {
                let text = self
                    .take_while(|letter| letter.is_ascii_digit() || "-T:+Z".contains(letter))
                    .to_string();
                let time = read_time(&text)
                    .ok_or_else(|| format!("offset {position}: invalid TIME value"))?;
                Token::Argument(Argument::Time(time, text))
            }
            "DATE" if self.next_if_is(' ') => {
                let text = self
                    .take_while(|letter| letter.is_ascii_digit() || letter == '-')
                    .to_string();
                let date = read_date(&text)
                    .ok_or_else(|| format!("offset {position}: invalid DATE value"))?;
                Token::Argument(Argument::Date(date, text))
            }
            "AND" => Token::And,
            "EXISTS" => Token::Operator(Operator::Exists),
            "CONTAINS" => Token::Operator(Operator::Contains),
            _ => Token::Tag(word.to_string()),
        })
    }
}

impl Query {
    /// Reads a query.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut scanner = Scanner::new(text);
        let mut conditions = Vec::new();
        loop {
            conditions.push(parse_condition(&mut scanner)?);
            let position = scanner.position();
            match scanner.next()? {
                None => return Ok(Self { conditions }),
                Some(Token::And) => {}
                Some(_) => return Err(format!("offset {position}: want AND operator")),
            }
        }
    }

    /// Whether something fits only when an attribute has this value.
    pub(crate) fn asks_for(&self, tag: &str, value: &str) -> bool {
        self.conditions.iter().any(|condition| {
            condition.tag == tag
                && condition.operator == Operator::Equal
                && condition.argument == Argument::Text(value.to_string())
        })
    }

    /// Whether the events have what the query asks for. No events match nothing.
    pub(crate) fn matches(&self, events: &[Event]) -> bool {
        !events.is_empty()
            && self
                .conditions
                .iter()
                .all(|condition| events.iter().any(|event| condition.fits(event)))
    }
}

fn parse_condition(scanner: &mut Scanner<'_>) -> Result<Condition, String> {
    let mut wanted = |what: &str| {
        let position = scanner.position();
        scanner
            .next()?
            .ok_or_else(|| format!("offset {position}: EOF"))
            .map(|token| (token, format!("offset {position}: wanted {what}")))
    };
    let tag = match wanted("tag")? {
        (Token::Tag(tag), _) => tag,
        (_, error) => return Err(error),
    };
    let operator = match wanted("an operator")? {
        (Token::Operator(operator), _) => operator,
        (_, error) => return Err(error),
    };
    let argument = if operator == Operator::Exists {
        Argument::None
    } else {
        let (token, error) = wanted("an argument that fits the operator")?;
        let Token::Argument(argument) = token else {
            return Err(error);
        };
        let is_text = matches!(argument, Argument::Text(_));
        let fits = match operator {
            Operator::Equal => true,
            Operator::Contains => is_text,
            _ => !is_text,
        };
        if !fits {
            return Err(error);
        }
        argument
    };
    Ok(Condition {
        tag,
        operator,
        argument,
    })
}

/// The number a text starts with.
fn leading_number(text: &str) -> Option<f64> {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(text);
    let fraction = text
        .get(whole..)
        .and_then(|rest| rest.strip_prefix('.'))
        .map_or(0, digits);
    let end = if fraction > 0 {
        whole + 1 + fraction
    } else {
        whole
    };
    text.get(..end)?.parse().ok()
}

impl Condition {
    fn fits(&self, event: &Event) -> bool {
        if self.tag == event.r#type {
            return self.accepts("");
        }
        let Some(key) = self
            .tag
            .strip_prefix(event.r#type.as_str())
            .and_then(|rest| rest.strip_prefix('.'))
        else {
            return false;
        };
        event
            .attributes
            .iter()
            .any(|attribute| attribute.key == key && self.accepts(&attribute.value))
    }

    fn accepts(&self, value: &str) -> bool {
        match (&self.argument, self.operator) {
            (_, Operator::Exists) => true,
            (Argument::Text(text), Operator::Contains) => value.contains(text),
            (Argument::Text(text), _) => value == text,
            (Argument::Number(number, _), operator) => {
                leading_number(value).is_some_and(|value| compare(operator, &value, number))
            }
            (Argument::Date(date, _), operator) => {
                read_date(value).is_some_and(|value| compare(operator, &value, date))
            }
            (Argument::Time(time, _), operator) => {
                read_time(value).is_some_and(|value| compare(operator, &value, time))
            }
            (Argument::None, _) => false,
        }
    }
}

fn compare<T: PartialOrd>(operator: Operator, value: &T, argument: &T) -> bool {
    match operator {
        Operator::Equal => value == argument,
        Operator::Less => value < argument,
        Operator::LessOrEqual => value <= argument,
        Operator::Greater => value > argument,
        Operator::GreaterOrEqual => value >= argument,
        Operator::Contains | Operator::Exists => false,
    }
}

#[cfg(test)]
mod tests {
    use platform_consensus::proto::abci::EventAttribute;

    use super::*;

    fn event(kind: &str, attributes: &[(&str, &str)]) -> Event {
        Event {
            r#type: kind.to_string(),
            attributes: attributes
                .iter()
                .map(|(key, value)| EventAttribute {
                    key: key.to_string(),
                    value: value.to_string(),
                    index: true,
                })
                .collect(),
        }
    }

    #[test]
    fn should_match_what_tenderdash_matches() {
        let events = [
            event("tm", &[("event", "Tx")]),
            event("tx", &[("hash", "AB"), ("height", "12")]),
            event("transfer", &[("amount", "7.5dash"), ("day", "2026-12-22")]),
            event("paid", &[]),
        ];
        for (query, is_match) in [
            ("tm.event = 'Tx'", true),
            ("tm.event='Tx' AND tx.height>=12", true),
            ("tm.event = 'Tx' AND tx.height < 12", false),
            ("tx.hash CONTAINS 'B'", true),
            ("tx.hash = 'ab'", false),
            ("transfer.amount > 7 AND transfer.amount <= 7.5", true),
            ("transfer.day > DATE 2026-12-21", true),
            ("transfer.day = TIME 2026-12-22T00:00:00Z", false),
            ("paid EXISTS", true),
            ("paid.amount EXISTS", false),
            ("transfer.amount EXISTS", true),
        ] {
            let parsed = Query::parse(query).expect(query);
            assert_eq!(parsed.matches(&events), is_match, "{query}");
            assert!(!parsed.matches(&[]));
        }
    }

    #[test]
    fn should_refuse_what_is_no_query() {
        for query in [
            "",
            "tm.event",
            "tm.event =",
            "= 5",
            "a = 'b",
            "a > 'b'",
            "a CONTAINS 5",
            "a = 5 b = 6",
            "a = 5 AND",
            "a ! 5",
            "a = DATE 2026-13-01",
        ] {
            assert!(Query::parse(query).is_err(), "{query}");
        }
    }
}
