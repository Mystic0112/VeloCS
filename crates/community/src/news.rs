use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    All,
    Community,
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Recent,
    Today,
    Week,
    Month,
    Oldest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Heading,
    Paragraph,
    ListItem,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub kind: BlockKind,
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct News {
    pub id: String,
    pub title: String,
    pub url: String,
    pub category: Category,
    pub timestamp: i64,
    pub summary: String,
    pub blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Feed {
    appnews: AppNews,
}

#[derive(Deserialize)]
struct AppNews {
    newsitems: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    gid: String,
    title: String,
    url: String,
    contents: String,
    date: i64,
    tags: Option<Vec<String>>,
}

pub fn filter_news<T: TimeZone>(
    news: &[News],
    category: Category,
    period: Period,
    now: &DateTime<T>,
) -> Vec<usize> {
    let today = now.date_naive();
    let zone = now.timezone();
    let mut indices: Vec<_> = news
        .iter()
        .enumerate()
        .filter(|(_, item)| category == Category::All || item.category == category)
        .filter(|(_, item)| {
            let days = date_in_zone(item.timestamp, &zone)
                .map(|date| today.signed_duration_since(date).num_days());
            match period {
                Period::Today => days == Some(0),
                Period::Week => days.is_some_and(|days| (0..7).contains(&days)),
                Period::Month => days.is_some_and(|days| (0..30).contains(&days)),
                Period::Recent | Period::Oldest => true,
            }
        })
        .map(|(index, _)| index)
        .collect();
    indices.sort_by(|&a, &b| {
        if period == Period::Oldest {
            news[a].timestamp.cmp(&news[b].timestamp)
        } else {
            news[b].timestamp.cmp(&news[a].timestamp)
        }
    });
    indices
}

fn date_in_zone(timestamp: i64, zone: &impl TimeZone) -> Option<NaiveDate> {
    let utc = DateTime::<Utc>::from_timestamp(timestamp, 0)?;
    if !(1..=9999).contains(&utc.year()) {
        return None;
    }
    let date = utc.with_timezone(zone).date_naive();
    (1..=9999).contains(&date.year()).then_some(date)
}

pub fn date_label<T: TimeZone>(timestamp: i64, now: &DateTime<T>) -> String {
    let Some(date) = date_in_zone(timestamp, &now.timezone()) else {
        return String::new();
    };
    match now.date_naive().signed_duration_since(date).num_days() {
        0 => "Hoje".into(),
        1 => "Ontem".into(),
        _ => date.format("%d/%m/%Y").to_string(),
    }
}

pub(crate) fn parse(body: &[u8]) -> Result<Vec<News>, Error> {
    let feed: Feed = serde_json::from_slice(body).map_err(|_| Error::Data)?;
    Ok(feed
        .appnews
        .newsitems
        .into_iter()
        .map(|item| {
            let blocks = bbcode(&item.contents);
            News {
                id: item.gid,
                title: clean(&item.title),
                url: item.url,
                timestamp: item.date,
                category: if item
                    .tags
                    .is_some_and(|tags| tags.iter().any(|tag| tag == "patchnotes"))
                {
                    Category::Updates
                } else {
                    Category::Community
                },
                summary: summarize(&blocks),
                blocks,
            }
        })
        .collect())
}

fn summarize(blocks: &[Block]) -> String {
    let mut text = String::new();
    let mut separator = "";
    for block in blocks {
        let part = match block.kind {
            BlockKind::Paragraph => block.text.trim(),
            BlockKind::Heading | BlockKind::ListItem => {
                block
                    .text
                    .trim()
                    .trim_end_matches([':', ';', ','])
                    .trim_end()
            }
        };
        if part.is_empty() {
            continue;
        }
        text.push_str(separator);
        text.push_str(part);
        separator = if part.ends_with(['.', '!', '?', '…', ':', ';', ',']) {
            " "
        } else {
            ". "
        };
    }
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return String::new();
    };
    let mut length = first.chars().count();
    let mut summary: String = first.chars().take(220).collect();
    for word in words {
        length += 1 + word.chars().count();
        if length > 220 {
            break;
        }
        summary.push(' ');
        summary.push_str(word);
    }
    summary
}

fn bbcode(input: &str) -> Vec<Block> {
    let input = input.replace("\\[", "[").replace("\\]", "]");
    let mut rest = input.as_str();
    let mut blocks = Vec::new();
    let mut buffer = String::new();
    let mut kind = BlockKind::Paragraph;
    let mut hidden: Option<String> = None;
    while !rest.is_empty() {
        if let Some(path) = rest.strip_prefix("{STEAM_CLAN_LOC_IMAGE}") {
            let consumed = path
                .find(|c: char| c.is_whitespace() || matches!(c, '[' | '<'))
                .unwrap_or(path.len());
            rest = &path[consumed..];
            continue;
        }
        if let Some((opener, closer, stops)) = match rest.as_bytes()[0] {
            b'[' => Some(('[', ']', ['[', ']', '\n'])),
            b'<' => Some(('<', '>', ['<', '>', '\n'])),
            _ => None,
        } && let Some(end) = rest[1..].find(stops).map(|index| index + 1)
            && rest[end..].starts_with(closer)
        {
            let raw = rest[1..end].trim();
            let closing = raw.starts_with('/');
            let name = raw
                .trim_start_matches('/')
                .split(['=', ' ', '\t', '/'])
                .next()
                .unwrap_or("");
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'*' || b == b'-')
            {
                let name = name.to_ascii_lowercase();
                if let Some(tag) = hidden.as_deref() {
                    if closing && name == tag {
                        hidden = None;
                    }
                } else {
                    match name.as_str() {
                        "img" | "previewyoutube" | "youtube" | "video"
                            if !closing && opener == '[' =>
                        {
                            hidden = Some(name);
                        }
                        "script" | "style" if !closing => hidden = Some(name),
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            flush(&mut blocks, &mut buffer, kind);
                            kind = if closing {
                                BlockKind::Paragraph
                            } else {
                                BlockKind::Heading
                            };
                        }
                        "*" | "li" => {
                            flush(&mut blocks, &mut buffer, kind);
                            kind = if closing {
                                BlockKind::Paragraph
                            } else {
                                BlockKind::ListItem
                            };
                        }
                        "list" | "olist" | "ul" | "ol" | "p" | "quote" | "hr" => {
                            flush(&mut blocks, &mut buffer, kind);
                            kind = BlockKind::Paragraph;
                        }
                        "td" | "th" => buffer.push(' '),
                        "br" | "tr" => flush(&mut blocks, &mut buffer, kind),
                        _ => (),
                    }
                }
                rest = &rest[end + 1..];
                continue;
            }
        }
        let character = rest.chars().next().expect("texto não vazio");
        rest = &rest[character.len_utf8()..];
        if hidden.is_none() {
            if character == '\n' {
                let had_text = !buffer.trim().is_empty();
                flush(&mut blocks, &mut buffer, kind);
                if had_text {
                    kind = BlockKind::Paragraph;
                }
            } else {
                buffer.push(character);
            }
        }
    }
    flush(&mut blocks, &mut buffer, kind);
    blocks
}

fn flush(blocks: &mut Vec<Block>, buffer: &mut String, kind: BlockKind) {
    let text = clean(buffer);
    buffer.clear();
    if !text.is_empty() {
        blocks.push(Block { kind, text });
    }
}

fn clean(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('&') {
        text.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        if let Some(end) = rest.bytes().take(32).position(|b| b == b';')
            && let Some(decoded) = entity(&rest[..end])
        {
            text.push_str(&decoded);
            rest = &rest[end + 1..];
        } else {
            text.push('&');
        }
    }
    text.push_str(rest);
    text.retain(|c| !c.is_control() || c.is_whitespace());
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn entity(name: &str) -> Option<Cow<'static, str>> {
    if let Some(number) = name.strip_prefix('#') {
        let value = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        let character = char::from_u32(value)
            .filter(|&c| c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        return Some(character.to_string().into());
    }

    // Referências nomeadas HTML5 da tabela html.entities do Python.
    static ENTITIES: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    let value = match name {
        "Tab" => "\t",
        "NewLine" => "\n",
        _ => ENTITIES
            .get_or_init(|| {
                include_str!("html_entities.tsv")
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .collect()
            })
            .get(name)?,
    };
    Some(value.into())
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn summary_separates_headings_list_items_and_paragraphs() {
        let blocks = bbcode(concat!(
            "[h2]Cache[/h2][list][*]Fixed a pixel gap[*]Updated lighting![/list]",
            "[p]More fixes[/p][h2]Mirage:[/h2][p]Fixed a collision.[/p][p]Other changes[/p]",
        ));
        assert_eq!(
            summarize(&blocks),
            "Cache. Fixed a pixel gap. Updated lighting! More fixes. Mirage. Fixed a collision. Other changes"
        );
    }

    #[test]
    fn steam_bbcode_and_untrusted_content() {
        let input = r#"\[h2\]Atualiza&ccedil;&atilde;o &amp; teste\[/h2\]
            [p]Um [b]texto[/b] &#233; &#x1f600;.[/p]
            [list][*]Primeiro[/*][*][url=https://evil.test]Segundo[/url][/list]
            [img]{STEAM_CLAN_LOC_IMAGE}/x.png[/img] {STEAM_CLAN_LOC_IMAGE}/y.jpg
            [previewyoutube=42;full][/previewyoutube]<img src=x onerror=run()>
            <script>run()</script>&lt;script&gt;"#;
        let blocks = bbcode(input);
        assert_eq!(
            blocks
                .iter()
                .map(|block| (block.kind, block.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (BlockKind::Heading, "Atualização & teste"),
                (BlockKind::Paragraph, "Um texto é 😀."),
                (BlockKind::ListItem, "Primeiro"),
                (BlockKind::ListItem, "Segundo"),
                (BlockKind::Paragraph, "<script>"),
            ]
        );
        assert_eq!(clean("&NotEqualTilde;&frac12;&Tab;teste"), "≂̸½ teste");
        assert_eq!(
            summarize(&[Block {
                kind: BlockKind::Paragraph,
                text: format!("{} palavra", "é".repeat(216))
            }]),
            "é".repeat(216)
        );
    }

    #[test]
    fn filters_and_dates_use_local_calendar() {
        let zone = FixedOffset::west_opt(3 * 3600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 29, 0, 30, 0).unwrap();
        let body = format!(
            r#"{{"appnews":{{"newsitems":[
            {{"gid":"x","title":"Antiga","url":"","contents":"","date":{}}},
            {{"gid":"y","title":"Hoje","url":"","contents":"","date":{},"tags":["patchnotes"]}},
            {{"gid":"z","title":"Ontem","url":"","contents":"","date":{}}}
            ]}}}}"#,
            now.timestamp() - 8 * 86400,
            now.timestamp(),
            now.timestamp() - 3600
        );
        let items = parse(body.as_bytes()).unwrap();
        assert_eq!(
            filter_news(&items, Category::All, Period::Recent, &now),
            [1, 2, 0]
        );
        assert_eq!(
            filter_news(&items, Category::All, Period::Oldest, &now),
            [0, 2, 1]
        );
        assert_eq!(filter_news(&items, Category::All, Period::Today, &now), [1]);
        assert_eq!(
            filter_news(&items, Category::All, Period::Week, &now),
            [1, 2]
        );
        assert_eq!(
            filter_news(&items, Category::Community, Period::Month, &now),
            [2, 0]
        );
        assert_eq!(
            filter_news(&items, Category::Updates, Period::Month, &now),
            [1]
        );
        assert_eq!(date_label(items[1].timestamp, &now), "Hoje");
        assert_eq!(date_label(items[2].timestamp, &now), "Ontem");
        assert_eq!(date_label(items[0].timestamp, &now), "21/12/2026");
        assert_eq!(date_label(i64::MAX, &now), "");
    }
}
