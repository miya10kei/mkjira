//! 小さなJQLの評価器。mkjiraが作る条件と、デモでの検索に足りる範囲だけを扱う。

use std::cmp::Reverse;

use jiff::{SignedDuration, Timestamp, tz::TimeZone};

use super::{Issue, ME, PRIORITIES, STATUSES, State, TYPES, find, name_of};
use crate::time;

/// 条件に合う課題の番号を、並び順のとおりに返す
pub fn search(state: &State, jql: &str) -> Result<Vec<usize>, String> {
    let lower = jql.to_ascii_lowercase();
    let (condition, order) = match lower.find("order by") {
        Some(at) => (&jql[..at], lower[at + 8..].trim()),
        None => (jql, ""),
    };
    let tokens = tokenize(condition);
    if tokens.is_empty() {
        return Err("検索条件のないJQLは実行できません。条件を追加してください。".into());
    }
    let mut found = Vec::new();
    for (i, issue) in state.issues.iter().enumerate() {
        let mut parser = Parser {
            state,
            issue,
            tokens: &tokens,
            position: 0,
        };
        let is_match = parser.any()?;
        if let Some(token) = tokens.get(parser.position) {
            return Err(format!("JQLの '{token}' の付近に誤りがあります。"));
        }
        if is_match {
            found.push(i);
        }
    }
    if order.starts_with("updated") {
        found.sort_by_key(|i| Reverse(state.issues[*i].updated));
    } else if order.starts_with("lastviewed") {
        found.sort_by_key(|i| Reverse(state.issues[*i].viewed));
    }
    Ok(found)
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let mut token = String::from(character);
        match character {
            _ if character.is_whitespace() => continue,
            '"' | '\'' => {
                token.clear();
                token.extend(characters.by_ref().take_while(|c| *c != character));
            }
            '(' | ')' | ',' | '=' | '~' => {}
            '!' | '<' | '>' => {
                if let Some(next) = characters.next_if(|c| "=~".contains(*c)) {
                    token.push(next);
                }
            }
            _ => {
                while let Some(next) =
                    characters.next_if(|c| !c.is_whitespace() && !"(),=<>!~\"'".contains(*c))
                {
                    token.push(next);
                }
            }
        }
        tokens.push(token);
    }
    tokens
}

struct Parser<'a> {
    state: &'a State,
    issue: &'a Issue,
    tokens: &'a [String],
    position: usize,
}

impl Parser<'_> {
    fn word(&mut self, word: &str) -> bool {
        let is_next = self
            .tokens
            .get(self.position)
            .is_some_and(|t| t.eq_ignore_ascii_case(word));
        self.position += usize::from(is_next);
        is_next
    }

    fn next(&mut self) -> String {
        self.position += 1;
        self.tokens
            .get(self.position - 1)
            .cloned()
            .unwrap_or_default()
    }

    fn any(&mut self) -> Result<bool, String> {
        let mut result = self.all()?;
        while self.word("or") {
            result |= self.all()?;
        }
        Ok(result)
    }

    fn all(&mut self) -> Result<bool, String> {
        let mut result = self.not()?;
        while self.word("and") {
            result &= self.not()?;
        }
        Ok(result)
    }

    fn not(&mut self) -> Result<bool, String> {
        if self.word("not") {
            return Ok(!self.not()?);
        }
        if self.word("(") {
            let result = self.any()?;
            return if self.word(")") {
                Ok(result)
            } else {
                Err("JQLの ')' が足りません。".into())
            };
        }
        self.clause()
    }

    fn value(&mut self) -> String {
        let mut value = self.next();
        if self.word("(") {
            while self.position < self.tokens.len() && !self.word(")") {
                self.position += 1;
            }
            value += "()";
        }
        value
    }

    fn clause(&mut self) -> Result<bool, String> {
        let field = self.next().to_lowercase();
        let mut operator = self.next().to_lowercase();
        if operator == "not" && self.word("in") {
            operator = "not in".into();
        } else if operator == "is" && self.word("not") {
            operator = "is not".into();
        }
        let mut values = Vec::new();
        if operator.ends_with("in") && self.word("(") {
            while self.position < self.tokens.len() && !self.word(")") {
                values.push(self.value());
                self.word(",");
            }
        } else if self.position < self.tokens.len() {
            values.push(self.value());
        }
        let Some(first) = values.first() else {
            return Err(format!(
                "JQLの '{}' の後に値が必要です。",
                format!("{field} {operator}").trim()
            ));
        };
        if field == "filter" {
            return Ok(!self.state.hides_epics || self.issue.kind != "10");
        }
        if field == "hierarchylevel" && operator == ">=" {
            let level = find(&TYPES, |t| t.0 == self.issue.kind).2;
            return Ok(first.parse::<i64>().is_ok_and(|least| level >= least));
        }
        let have = self.values(&field).ok_or_else(|| {
            format!("フィールド '{field}' は存在しないか、閲覧する権限がありません。")
        })?;
        let is_match = |value: &String| match value.to_lowercase().as_str() {
            "empty" | "null" => have.is_empty(),
            "issuehistory()" => self.issue.viewed > 0,
            "currentuser()" => have.iter().any(|have| have == ME),
            value => have.iter().any(|have| have.to_lowercase() == value),
        };
        match operator.as_str() {
            "=" | "in" | "is" => Ok(values.iter().any(is_match)),
            "!=" | "not in" | "is not" => Ok(!values.iter().any(is_match)),
            "~" => Ok(have
                .join(" ")
                .to_lowercase()
                .contains(&first.to_lowercase())),
            ">" | ">=" | "<" | "<=" => {
                let at = when(first).ok_or(format!("日付 '{first}' を読めません。"))?;
                let have = have.first().and_then(|have| have.parse::<Timestamp>().ok());
                Ok(have.is_some_and(|have| operator.starts_with('>') == (have > at)))
            }
            _ => Err(format!("演算子 '{operator}' は使えません。")),
        }
    }

    fn values(&self, field: &str) -> Option<Vec<String>> {
        let issue = self.issue;
        let one = |value: &str| Some(vec![value.to_owned()]);
        match field {
            "project" => one(issue.project()),
            "key" | "issuekey" | "issue" => one(issue.key),
            "status" => one(find(&STATUSES, |s| s.0 == issue.status).1),
            "statuscategory" => one(match issue.category() {
                "new" => "To Do",
                "done" => "Done",
                _ => "In Progress",
            }),
            "assignee" => Some(issue.assignee.iter().cloned().collect()),
            "priority" => one(name_of(&PRIORITIES, &issue.priority)),
            "issuetype" | "type" => one(find(&TYPES, |t| t.0 == issue.kind).1),
            "parent" if issue.parent.is_empty() => Some(Vec::new()),
            "parent" => one(issue.parent),
            "labels" => Some(issue.labels.clone()),
            "fixversion" => {
                let versions = self
                    .state
                    .versions
                    .iter()
                    .filter(|v| issue.fix.contains(&v.id));
                Some(
                    versions
                        .flat_map(|v| [v.id.clone(), v.name.clone()])
                        .collect(),
                )
            }
            "summary" | "text" => one(&issue.summary),
            "updated" | "statuscategorychangeddate" => one(&issue.updated.to_string()),
            _ => None,
        }
    }
}

/// `2026-12-28`か、`-14d`のような今からの差
fn when(text: &str) -> Option<Timestamp> {
    if let Some(date) = time::parse_date(text) {
        return Some(date.to_zoned_datetime(TimeZone::system()).ok()?.timestamp());
    }
    let (number, unit) = text.strip_prefix('-')?.split_at_checked(text.len() - 2)?;
    let hours = match unit {
        "h" => 1,
        "d" => 24,
        "w" => 24 * 7,
        _ => return None,
    };
    let ago = SignedDuration::from_hours(number.parse::<i64>().ok()? * hours);
    Timestamp::now().checked_sub(ago).ok()
}
