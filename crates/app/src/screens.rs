//! Tabela única de telas: rota, título e épico do backlog que a implementa.

use crate::ui::{Screen, ScreenInfo};

/// As rotas seguem as do renderer original.
const SCREENS: &[(Screen, &str, &str, &str)] = &[
    (Screen::Home, "/", "Início", ""),
    (Screen::Fps, "/fps", "FPS+", "EP-6"),
    (Screen::CpuTuning, "/fps/cpu-tuning", "CPU Tuning", "EP-6"),
    (Screen::GpuTuning, "/fps/gpu-tuning", "GPU Tuning", "EP-6"),
    (Screen::Setup, "/fps/setup", "Assistente de tuning", "EP-6"),
    (Screen::ProConfig, "/pro-config", "PRO Config", "EP-7"),
    (Screen::Editor, "/editor", "Crosshair e viewmodel", "EP-7"),
    (Screen::Mouse, "/mouse", "Mouse", "EP-7"),
    (Screen::Clips, "/clips", "Clips", "EP-9"),
    (Screen::News, "/news", "Notícias", "EP-10"),
    (Screen::Matches, "/matches", "Partidas", "EP-10"),
    (Screen::Ranking, "/ranking", "Ranking", "EP-10"),
    (Screen::Teams, "/teams", "Times", "EP-10"),
    (Screen::Giveaway, "/giveaway", "Sorteios", "EP-10"),
    (Screen::Settings, "/settings", "Configurações", "EP-11"),
];

pub fn from_path(path: &str) -> Option<Screen> {
    SCREENS.iter().find(|s| s.1 == path).map(|s| s.0)
}

pub fn info(screen: Screen) -> ScreenInfo {
    SCREENS
        .iter()
        .find(|s| s.0 == screen)
        .map(|&(_, _, title, epic)| ScreenInfo {
            title: title.into(),
            epic: epic.into(),
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_unique_and_resolve_to_their_screen() {
        for &(screen, path, title, _) in SCREENS {
            assert_eq!(from_path(path), Some(screen), "{path}");
            assert_eq!(info(screen).title, title);
        }
        assert_eq!(from_path("/nao-existe"), None);
    }
}
