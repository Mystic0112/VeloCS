use std::{collections::HashMap, future::Future};

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Global,
    Europe,
    Americas,
    Asia,
}

impl Region {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Europe => "europe",
            Self::Americas => "americas",
            Self::Asia => "asia",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Ranking {
    pub date: String,
    pub teams: Vec<Team>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Team {
    pub position: i32,
    pub change: i32,
    pub team: String,
    pub players: Vec<String>,
    pub points: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamSort {
    Ranking,
    Name,
}

pub fn paginate(teams: &[Team], sort: TeamSort, page: usize) -> (Vec<&Team>, usize, usize) {
    const PER_PAGE: usize = 24;
    let pages = teams.len().div_ceil(PER_PAGE);
    let page = page.clamp(1, pages.max(1));
    let mut rows: Vec<_> = teams.iter().collect();
    match sort {
        TeamSort::Ranking => rows.sort_by_key(|team| team.position),
        TeamSort::Name => rows.sort_by_cached_key(|team| (team.team.to_lowercase(), team.position)),
    }
    (
        rows.into_iter()
            .skip((page - 1) * PER_PAGE)
            .take(PER_PAGE)
            .collect(),
        page,
        pages,
    )
}

fn cells(line: &str) -> Vec<String> {
    let Some(line) = line.trim().strip_prefix('|') else {
        return Vec::new();
    };
    let mut chars = line.chars().peekable();
    let mut cells = Vec::with_capacity(4);
    let mut cell = String::new();
    while let Some(c) = chars.next() {
        match c {
            '|' => {
                cells.push(cell.trim().to_owned());
                cell.clear();
                if cells.len() == 4 {
                    return cells;
                }
            }
            '\\' if matches!(chars.peek(), Some('|' | '\\')) => {
                cell.push(chars.next().expect("caractere escapado"));
            }
            _ => cell.push(c),
        }
    }
    if cells.len() == 3 {
        cells.push(cell.trim().to_owned());
    }
    cells
}

fn parse(markdown: &[u8]) -> Result<Vec<Team>, Error> {
    let markdown = std::str::from_utf8(markdown).map_err(|_| Error::Data)?;
    let mut teams: Vec<_> = markdown
        .lines()
        .filter_map(|line| {
            let [standing, points, team, roster]: [String; 4] = cells(line).try_into().ok()?;
            let position = standing.parse().ok()?;
            let points = points.parse().ok()?;
            if position <= 0 || points < 0 || team.is_empty() {
                return None;
            }
            Some(Team {
                position,
                change: 0,
                team,
                players: roster
                    .split(',')
                    .map(str::trim)
                    .filter(|player| !player.is_empty())
                    .map(str::to_owned)
                    .collect(),
                points,
            })
        })
        .collect();
    if teams.is_empty() {
        return Err(Error::Data);
    }
    teams.sort_by_key(|team| team.position);
    Ok(teams)
}

fn mondays(cutoff: NaiveDate, first_monday_first: bool) -> Vec<NaiveDate> {
    let month = cutoff.with_day(1).expect("primeiro dia do mês");
    let mut dates = Vec::new();
    for offset in 0..4 {
        let Some(start) = month.checked_sub_months(Months::new(offset)) else {
            break;
        };
        let days = (7 - start.weekday().num_days_from_monday()) % 7;
        let mut in_month: Vec<_> = (0..5)
            .filter_map(|week| start.checked_add_days(Days::new(u64::from(days + 7 * week))))
            .take_while(|date| date.month() == start.month() && *date <= cutoff)
            .collect();
        if first_monday_first && !in_month.is_empty() {
            dates.push(in_month.remove(0));
        }
        dates.extend(in_month.into_iter().rev());
    }
    dates.truncate(16);
    dates
}

async fn find<F>(
    region: Region,
    cutoff: NaiveDate,
    first_monday_first: bool,
    get: &mut impl FnMut(String) -> F,
) -> Result<(NaiveDate, Vec<Team>), Error>
where
    F: Future<Output = Result<Option<Vec<u8>>, Error>>,
{
    for date in mondays(cutoff, first_monday_first) {
        let url = format!(
            "https://raw.githubusercontent.com/ValveSoftware/counter-strike_regional_standings/main/live/{}/standings_{}_{}.md",
            date.format("%Y"),
            region.as_str(),
            date.format("%Y_%m_%d")
        );
        if let Some(body) = get(url).await? {
            return Ok((date, parse(&body)?));
        }
    }
    Err(Error::Missing)
}

pub(crate) async fn load<F>(
    region: Region,
    today: NaiveDate,
    mut get: impl FnMut(String) -> F,
) -> Result<Ranking, Error>
where
    F: Future<Output = Result<Option<Vec<u8>>, Error>>,
{
    let (date, mut teams) = find(region, today, true, &mut get).await?;
    if let Some(cutoff) = date.pred_opt()
        && let Ok((_, previous)) = find(region, cutoff, false, &mut get).await
    {
        let positions: HashMap<_, _> = previous
            .iter()
            .map(|team| (team.team.to_lowercase(), team.position))
            .collect();
        for team in &mut teams {
            if let Some(position) = positions.get(&team.team.to_lowercase()) {
                team.change = position - team.position;
            }
        }
    }
    Ok(Ranking {
        date: date.format("%d/%m/%Y").to_string(),
        teams,
    })
}

#[cfg(test)]
mod tests {
    use std::future::ready;

    use super::*;

    const SAMPLE: &[u8] = br#"
| Standing | Points | Team Name | Roster | |
| :- | -: | :- | :- | :- |
| 4 | 1400 | Empty | | [details](details/a.md) |
| broken | 10 | Nope | X |
| 1 | 1959 | MOUZ \| Academy | PR, Spinx, torzsi |
| 2 | 1800 | New | A, , B |
"#;

    #[test]
    fn markdown_tolerante() {
        let teams = parse(SAMPLE).unwrap();
        assert_eq!(teams.len(), 3);
        assert_eq!(teams[0].team, "MOUZ | Academy");
        assert_eq!(teams[0].points, 1959);
        assert_eq!(teams[0].players, ["PR", "Spinx", "torzsi"]);
        assert!(teams[2].players.is_empty());
        assert!(matches!(parse(b"| bad | - | name | a |"), Err(Error::Data)));
    }

    #[tokio::test]
    async fn busca_anterior_na_virada_do_ano_e_calcula_variacao() {
        let today = NaiveDate::from_ymd_opt(2027, 1, 18).unwrap();
        let mut calls = Vec::new();
        let ranking = load(Region::Europe, today, |url: String| {
            calls.push(url.clone());
            ready(Ok(
                if url.ends_with("2027/standings_europe_2027_01_04.md") {
                    Some(SAMPLE.to_vec())
                } else if url.ends_with("2026/standings_europe_2026_12_07.md") {
                    Some(
                        br"| 3 | 1500 | MOUZ \| Academy | Player |
                         | 1 | 2400 | Empty | |"
                            .to_vec(),
                    )
                } else {
                    None
                },
            ))
        })
        .await
        .unwrap();
        assert_eq!(calls.len(), 5);
        assert!(calls[0].ends_with("2027_01_04.md"));
        assert_eq!(ranking.date, "04/01/2027");
        assert_eq!(
            ranking
                .teams
                .iter()
                .map(|team| team.change)
                .collect::<Vec<_>>(),
            [2, 0, -3]
        );
    }

    #[tokio::test]
    async fn fallback_e_limite_de_pedidos() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let mut calls = Vec::new();
        let ranking = load(Region::Asia, today, |url: String| {
            let found = url.ends_with("2026_12_21.md");
            calls.push(url);
            ready(Ok(found.then(|| SAMPLE.to_vec())))
        })
        .await
        .unwrap();
        assert_eq!(ranking.date, "21/12/2026");
        assert!(calls[0].ends_with("2026_12_07.md"));
        assert!(calls[1].ends_with("2026_12_28.md"));
        assert_eq!(calls.len(), 3 + 15);
        assert!(ranking.teams.iter().all(|team| team.change == 0));
        let mut misses = 0;
        assert!(matches!(
            load(Region::Asia, today, |_| {
                misses += 1;
                ready(Ok(None))
            })
            .await,
            Err(Error::Missing)
        ));
        assert_eq!(misses, 16);
    }

    #[test]
    fn paginacao_com_24_times_e_ordem_por_nome() {
        let teams: Vec<_> = (1..=49)
            .rev()
            .map(|position| Team {
                position,
                change: 0,
                team: format!("Time {:02}", 50 - position),
                players: vec![],
                points: 100,
            })
            .collect();
        let (rows, page, pages) = paginate(&teams, TeamSort::Ranking, 2);
        assert_eq!((rows.len(), page, pages, rows[0].position), (24, 2, 3, 25));
        let (rows, page, pages) = paginate(&teams, TeamSort::Name, 20);
        assert_eq!((rows.len(), page, pages, rows[0].position), (1, 3, 3, 1));
        assert_eq!(paginate(&[], TeamSort::Name, 0).2, 0);
    }
}
