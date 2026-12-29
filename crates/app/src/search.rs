use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{
    screens,
    ui::{MainWindow, Nav, Screen, Search, SearchResult},
};

const SCREENS: &[(Screen, &str, &str)] = &[
    (Screen::Home, "Navegação", "\u{e80f}"),
    (Screen::Settings, "Navegação", "\u{e713}"),
    (Screen::Fps, "Funcionalidades", "\u{ec4a}"),
    (Screen::ProConfig, "Funcionalidades", "\u{e9e9}"),
    (Screen::Clips, "Funcionalidades", "\u{e714}"),
    (Screen::Ranking, "Recursos", "\u{e9d2}"),
    (Screen::Teams, "Recursos", "\u{e716}"),
    (Screen::Matches, "Recursos", "\u{e787}"),
    (Screen::News, "Recursos", "\u{e8a5}"),
];
const SECTIONS: &[&str] = &[
    "Mira",
    "Viewmodel",
    "Vídeo",
    "HUD",
    "Radar",
    "Atalhos",
    "Geral",
];
const FIRST_SECTION: i32 = SCREENS.len() as i32;

pub fn connect(ui: &MainWindow) {
    let search = ui.global::<Search>();
    let entries = Rc::new(entries());
    search.set_results(ModelRc::new(VecModel::from(entries.as_ref().clone())));

    let weak = ui.as_weak();
    let catalog = Rc::clone(&entries);
    search.on_changed(move |query| {
        if let Some(ui) = weak.upgrade() {
            let search = ui.global::<Search>();
            search.set_results(ModelRc::new(VecModel::from(filter(&catalog, &query))));
            search.set_query(query);
        }
    });
    let weak = ui.as_weak();
    search.on_choose(move |index| {
        let Some((screen, section)) = destination(index) else {
            return;
        };
        if let Some(ui) = weak.upgrade() {
            let search = ui.global::<Search>();
            ui.global::<Nav>().set_current(screen);
            search.set_open(false);
            if let Some(section) = section {
                search.invoke_open_config_section(section);
            }
        }
    });
}

fn entries() -> Vec<SearchResult> {
    SCREENS
        .iter()
        .map(|&(screen, group, icon)| (screens::info(screen).title, group, icon))
        .chain(
            SECTIONS
                .iter()
                .map(|&title| (title.into(), "PRO Config", "\u{e9e9}")),
        )
        .enumerate()
        .map(|(index, (title, group, icon))| SearchResult {
            title,
            group: group.into(),
            icon: icon.into(),
            index: index as i32,
        })
        .collect()
}

fn destination(index: i32) -> Option<(Screen, Option<i32>)> {
    let index = usize::try_from(index).ok()?;
    if let Some(&(screen, _, _)) = SCREENS.get(index) {
        return Some((screen, None));
    }
    let section = index as i32 - FIRST_SECTION;
    SECTIONS
        .get(section as usize)
        .map(|_| (Screen::ProConfig, Some(section)))
}

fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !matches!(c, '\u{0300}'..='\u{036f}'))
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            _ => c,
        })
        .collect()
}

fn filter(entries: &[SearchResult], query: &str) -> Vec<SearchResult> {
    let query = normalize(query);
    let words: Vec<_> = query.split_whitespace().collect();
    let mut prefix = Vec::new();
    let mut subsequence = Vec::new();
    for entry in entries {
        let title = normalize(&entry.title);
        let mut title_words = title.split_whitespace();
        if words
            .iter()
            .all(|word| title_words.any(|part| part.starts_with(word)))
        {
            prefix.push(entry.clone());
        } else {
            let mut chars = title.chars();
            if words
                .iter()
                .flat_map(|word| word.chars())
                .all(|c| chars.any(|ch| ch == c))
            {
                subsequence.push(entry.clone());
            }
        }
    }
    prefix.extend(subsequence);
    prefix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_come_before_subsequences() {
        let results = filter(&entries(), "CON");
        assert_eq!(results[0].title, "Configurações");
        assert_eq!(results[1].title, "PRO Config");
        assert_eq!(filter(&entries(), "p c")[0].title, "PRO Config");
        assert_eq!(filter(&entries(), "rkg")[0].title, "Ranking");
    }

    #[test]
    fn ignores_case_and_accents_and_preserves_section_indices() {
        let entries = entries();
        assert_eq!(filter(&entries, "").len(), SCREENS.len() + SECTIONS.len());
        assert!(filter(&entries, "zz").is_empty());
        let video = &filter(&entries, "VI\u{301}DEO")[0];
        assert_eq!(video.title, "Vídeo");
        assert_eq!(destination(video.index), Some((Screen::ProConfig, Some(2))));
        for index in 0..7 {
            assert_eq!(
                destination(FIRST_SECTION + index),
                Some((Screen::ProConfig, Some(index)))
            );
        }
        assert_eq!(destination(-1), None);
    }
}
