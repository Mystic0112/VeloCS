//! Argumentos de linha de comando e deep links `CSClient://`.

use serde::{Deserialize, Serialize};

/// Pedido de abertura. Também é a mensagem que uma segunda instância envia à primeira.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub url: Option<String>,
    /// Abrir sem trazer a janela para a frente.
    pub background: bool,
}

impl Launch {
    /// `args` sem o nome do executável. O deep link chega como `--url -- <url>`.
    pub fn from_args(args: &[String]) -> Self {
        // O que vem depois de `--` é dado, nunca opção.
        let separator = args.iter().position(|a| a == "--");
        let options = &args[..separator.unwrap_or(args.len())];
        let has = |flag: &str| options.iter().any(|a| a == flag);
        Self {
            url: separator
                .filter(|_| has("--url"))
                .and_then(|i| args.get(i + 1))
                .cloned(),
            background: has("--start-minimized") || has("--hidden"),
        }
    }

    /// Rota pedida pelo deep link: `csclient://fps/cpu-tuning` vira `/fps/cpu-tuning`.
    pub fn route(&self) -> Option<String> {
        const SCHEME: &str = "csclient://";
        let url = self.url.as_deref()?;
        let rest = url
            .get(..SCHEME.len())
            .filter(|s| s.eq_ignore_ascii_case(SCHEME))
            .map(|s| &url[s.len()..])?;
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        Some(format!("/{}", path.trim_matches('/').to_ascii_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Launch {
        Launch::from_args(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_the_deep_link() {
        let l = launch(&["--url", "--", "CSClient://fps/cpu-tuning/?a=1"]);
        assert_eq!(l.route().as_deref(), Some("/fps/cpu-tuning"));
        assert!(!l.background);
    }

    #[test]
    fn ignores_incomplete_or_foreign_urls() {
        assert_eq!(launch(&["--url"]).url, None);
        assert_eq!(launch(&["--url", "--"]).url, None);
        assert_eq!(launch(&["--", "csclient://fps"]).url, None);
        assert_eq!(launch(&["--url", "--", "https://fps"]).route(), None);
        assert_eq!(launch(&["--url", "--", "é"]).route(), None);
    }

    #[test]
    fn link_content_cannot_inject_options() {
        assert!(!launch(&["--url", "--", "--hidden"]).background);
        assert!(launch(&["--hidden"]).background);
        assert!(!launch(&["--", "--start-minimized"]).background);
        assert!(launch(&["--start-minimized"]).background);
    }

    #[test]
    fn empty_link_goes_home() {
        assert_eq!(
            launch(&["--url", "--", "csclient://"]).route().as_deref(),
            Some("/")
        );
    }
}
