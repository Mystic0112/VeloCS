//! Lógica de HTTP `Range` do handler de mídia do app original (função `Jl`).
//! Só a decisão; quem serve o arquivo é outra camada.

/// Intervalo de bytes, inclusivo nas duas pontas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// Valor do cabeçalho `Content-Range` de uma resposta 206.
    pub fn content_range(&self, size: u64) -> String {
        format!("bytes {}-{}/{size}", self.start, self.end)
    }
}

/// O que responder dado o cabeçalho `Range` (se veio) e o tamanho do arquivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeOutcome {
    /// Sem `Range` (ou vazio): 200 com o arquivo inteiro.
    Full,
    /// 206 com este intervalo.
    Partial(ByteRange),
    /// 416; o `Content-Range` é `bytes */<tamanho>`.
    NotSatisfiable,
}

pub fn resolve_range(header: Option<&str>, size: u64) -> RangeOutcome {
    match header {
        None | Some("") => RangeOutcome::Full,
        Some(h) => parse_range(h, size).map_or(RangeOutcome::NotSatisfiable, RangeOutcome::Partial),
    }
}

/// Aceita só `bytes=<ini>-<fim>`, `bytes=<ini>-` e `bytes=-<sufixo>`; vários
/// intervalos, outra unidade ou intervalo fora do arquivo dão `None`.
///
/// Números gigantes saturam em `u64::MAX` (o JS perde precisão acima de 2^53;
/// nenhum tamanho de arquivo chega lá).
pub fn parse_range(header: &str, size: u64) -> Option<ByteRange> {
    let rest = header.trim_matches(js_whitespace).strip_prefix("bytes=")?;
    let (first, last) = rest.split_once('-')?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if size == 0 || !digits(first) || !digits(last) || (first.is_empty() && last.is_empty()) {
        return None;
    }
    let number = |s: &str| {
        s.bytes().fold(0u64, |n, b| {
            n.saturating_mul(10).saturating_add(u64::from(b - b'0'))
        })
    };
    let max_end = size - 1;

    if first.is_empty() {
        let suffix = number(last);
        return (suffix != 0).then(|| ByteRange {
            start: size.saturating_sub(suffix),
            end: max_end,
        });
    }
    let start = number(first);
    let end = if last.is_empty() {
        max_end
    } else {
        number(last).min(max_end)
    };
    (start <= end).then_some(ByteRange { start, end })
}

/// `String.prototype.trim` do JS: difere de `char::is_whitespace` no U+0085 e no BOM.
fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(start: u64, end: u64) -> Option<ByteRange> {
        Some(ByteRange { start, end })
    }

    #[test]
    fn matches_the_js_function_case_by_case() {
        // (cabeçalho, tamanho, esperado), os mesmos casos de `Jl`.
        let cases: &[(&str, u64, Option<ByteRange>)] = &[
            ("bytes=0-99", 1000, r(0, 99)),
            ("bytes=500-", 1000, r(500, 999)),
            ("bytes=0-", 1000, r(0, 999)),
            ("bytes=-100", 1000, r(900, 999)),
            ("bytes=-5000", 1000, r(0, 999)),
            ("bytes=-0", 1000, None),
            ("bytes=-", 1000, None),
            ("bytes=0-5000", 1000, r(0, 999)),
            ("bytes=999-999", 1000, r(999, 999)),
            ("bytes=1000-", 1000, None),
            ("bytes=1000-1500", 1000, None),
            ("bytes=50-10", 1000, None),
            ("bytes=0-0", 1, r(0, 0)),
            ("bytes=0-10", 0, None),
            ("bytes=-5", 0, None),
            ("  bytes=1-2 \n", 10, r(1, 2)),
            ("\u{feff}bytes=1-2", 10, r(1, 2)),
            ("\u{85}bytes=1-2", 10, None),
            ("bytes=007-009", 100, r(7, 9)),
            ("bytes=0-1,5-6", 100, None),
            ("bytes=a-5", 100, None),
            ("bytes=1-2-3", 100, None),
            ("bytes= 1-2", 100, None),
            ("bytes=1 -2", 100, None),
            ("Bytes=1-2", 100, None),
            ("items=1-2", 100, None),
            ("bytes=\u{661}-2", 100, None),
            ("", 100, None),
            ("bytes", 100, None),
        ];
        for (header, size, want) in cases {
            assert_eq!(parse_range(header, *size), *want, "{header:?} / {size}");
        }
    }

    #[test]
    fn huge_numbers_saturate_instead_of_panicking() {
        let big = "99999999999999999999999999";
        assert_eq!(parse_range(&format!("bytes={big}-"), 10), None);
        assert_eq!(parse_range(&format!("bytes=0-{big}"), 10), r(0, 9));
        assert_eq!(parse_range(&format!("bytes=-{big}"), 10), r(0, 9));
        assert_eq!(parse_range("bytes=0-", u64::MAX), r(0, u64::MAX - 1));
    }

    #[test]
    fn outcome_follows_the_response_decision_of_the_handler() {
        assert_eq!(resolve_range(None, 10), RangeOutcome::Full);
        assert_eq!(resolve_range(Some(""), 10), RangeOutcome::Full);
        assert_eq!(
            resolve_range(Some("bytes=2-3"), 10),
            RangeOutcome::Partial(ByteRange { start: 2, end: 3 })
        );
        assert_eq!(
            resolve_range(Some("bytes=20-30"), 10),
            RangeOutcome::NotSatisfiable
        );
        assert_eq!(
            resolve_range(Some("lixo"), 10),
            RangeOutcome::NotSatisfiable
        );
    }

    #[test]
    fn length_and_content_range_header() {
        let range = ByteRange { start: 2, end: 5 };
        assert_eq!(range.len(), 4);
        assert_eq!(range.content_range(10), "bytes 2-5/10");
    }
}
