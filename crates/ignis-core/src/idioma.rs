//! Idioma das mensagens que o Ignis gera: português do Brasil (padrão) ou inglês.
//!
//! O Ignis escreve tudo em português por dentro (a lógica compara alguns desses textos).
//! A tradução acontece só na saída: a API troca, na resposta JSON, cada texto que está
//! na tabela de [`idioma_en`](crate::idioma_en) pelo equivalente em inglês. Texto que não
//! está na tabela (nome de modelo, caminho, resposta do modelo) passa como está.
//!
//! Modelos com `{...}` casam a parte variável; essa parte também é traduzida
//! (ex.: "Carregando {} no motor {}…" com "Processador" vira "… on the CPU engine…").

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::idioma_en::{FRASES, TERMOS};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Idioma {
    #[default]
    PtBr,
    En,
}

impl Idioma {
    /// "pt-BR", "pt", "português" → PtBr; "en", "en-US", "english", "inglês" → En.
    pub fn de_texto(s: &str) -> Option<Self> {
        let s = s.trim().to_lowercase();
        if s.starts_with("en") || s == "inglês" || s == "ingles" {
            Some(Idioma::En)
        } else if s.starts_with("pt") || s.starts_with("portugu") {
            Some(Idioma::PtBr)
        } else {
            None
        }
    }

    pub fn codigo(self) -> &'static str {
        match self {
            Idioma::PtBr => "pt-BR",
            Idioma::En => "en",
        }
    }
}

/// Um texto da tabela com partes variáveis: "Baixando o motor {}…".
struct Modelo {
    /// Pedaços fixos entre as partes variáveis (sempre um a mais que `nomes`).
    pecas: Vec<&'static str>,
    /// Nome de cada parte variável ("" = posicional).
    nomes: Vec<&'static str>,
    /// Em inglês: pedaços fixos e, para cada lacuna, o índice da parte do português.
    en_pecas: Vec<&'static str>,
    en_ordem: Vec<usize>,
}

struct Tabela {
    exatas: HashMap<&'static str, &'static str>,
    termos: HashMap<&'static str, &'static str>,
    /// Do mais específico (mais texto fixo) para o menos.
    modelos: Vec<Modelo>,
}

/// Separa "a {x} b {} c" em (["a ", " b ", " c"], ["x", ""]).
fn partir(s: &'static str) -> (Vec<&'static str>, Vec<&'static str>) {
    let (mut pecas, mut nomes) = (Vec::new(), Vec::new());
    let mut resto = s;
    while let Some(i) = resto.find('{') {
        let Some(f) = resto[i..].find('}') else { break };
        pecas.push(&resto[..i]);
        let dentro = &resto[i + 1..i + f];
        nomes.push(dentro.split(':').next().unwrap_or(""));
        resto = &resto[i + f + 1..];
    }
    pecas.push(resto);
    (pecas, nomes)
}

fn montar_modelo(pt: &'static str, en: &'static str) -> Result<Modelo, String> {
    let (pecas, nomes) = partir(pt);
    let (en_pecas, en_nomes) = partir(en);
    if en_nomes.len() != nomes.len() {
        return Err(format!("número de lacunas diferente: {pt:?} → {en:?}"));
    }
    if pecas.iter().map(|p| p.chars().count()).sum::<usize>() < 4 {
        return Err(format!("pouco texto fixo, casaria qualquer coisa: {pt:?}"));
    }
    if pecas[1..pecas.len() - 1].iter().any(|p| p.is_empty()) {
        return Err(format!("duas lacunas juntas não dá para separar: {pt:?}"));
    }
    let mut usado = vec![false; nomes.len()];
    let mut en_ordem = Vec::new();
    for n in &en_nomes {
        let i = nomes
            .iter()
            .enumerate()
            .position(|(i, m)| !usado[i] && m == n)
            .ok_or_else(|| format!("lacuna {{{n}}} do inglês não existe no português: {pt:?}"))?;
        usado[i] = true;
        en_ordem.push(i);
    }
    Ok(Modelo { pecas, nomes, en_pecas, en_ordem })
}

fn tabela() -> &'static Tabela {
    static T: OnceLock<Tabela> = OnceLock::new();
    T.get_or_init(|| {
        let mut exatas = HashMap::new();
        let mut modelos = Vec::new();
        for &(pt, en) in FRASES {
            if pt.contains('{') {
                // o teste `tabela_consistente` garante que todos montam
                if let Ok(m) = montar_modelo(pt, en) {
                    modelos.push(m);
                }
            } else {
                exatas.insert(pt, en);
            }
        }
        modelos.sort_by_key(|m| std::cmp::Reverse(m.pecas.iter().map(|p| p.len()).sum::<usize>()));
        Tabela { exatas, termos: TERMOS.iter().copied().collect(), modelos }
    })
}

impl Modelo {
    fn casar<'a>(&self, s: &'a str) -> Option<Vec<&'a str>> {
        let ultima = self.pecas[self.pecas.len() - 1];
        if !s.starts_with(self.pecas[0]) || !s.ends_with(ultima) || s.len() < self.pecas[0].len() + ultima.len() {
            return None;
        }
        let fim = s.len() - ultima.len();
        let mut pos = self.pecas[0].len();
        let mut partes = Vec::with_capacity(self.nomes.len());
        for p in &self.pecas[1..self.pecas.len() - 1] {
            let i = s[pos..fim].find(p)?;
            partes.push(&s[pos..pos + i]);
            pos += i + p.len();
        }
        partes.push(&s[pos..fim]);
        Some(partes)
    }
}

/// O texto em inglês, ou `None` se não houver tradução.
/// `parte`: é a parte variável de um modelo (aí valem também os termos soltos).
fn ingles(s: &str, parte: bool, nivel: u8) -> Option<String> {
    if s.is_empty() || nivel > 4 {
        return None;
    }
    let t = tabela();
    if let Some(en) = t.exatas.get(s).or_else(|| if parte { t.termos.get(s) } else { None }) {
        return Some((*en).to_string());
    }
    for m in &t.modelos {
        if let Some(partes) = m.casar(s) {
            let mut out = String::with_capacity(s.len() + 16);
            for (k, peca) in m.en_pecas.iter().enumerate() {
                out.push_str(peca);
                if let Some(&i) = m.en_ordem.get(k) {
                    let p = partes[i];
                    out.push_str(&ingles(p, true, nivel + 1).unwrap_or_else(|| p.to_string()));
                }
            }
            return Some(out);
        }
    }
    // listas montadas pelo Ignis: "Vulkan: … | Processador: …", "a, b, c"
    for sep in [" | ", ", ", ": "] {
        if !s.contains(sep) {
            continue;
        }
        let pedacos: Vec<&str> = if sep == ": " { s.splitn(2, sep).collect() } else { s.split(sep).collect() };
        let mut mudou = false;
        let novos: Vec<String> = pedacos
            .iter()
            .map(|p| match ingles(p, parte, nivel + 1) {
                Some(en) => {
                    mudou = true;
                    en
                }
                None => p.to_string(),
            })
            .collect();
        if mudou {
            return Some(novos.join(sep));
        }
    }
    None
}

/// Texto no idioma pedido (o português volta como está).
pub fn traduzir(s: &str, idioma: Idioma) -> Cow<'_, str> {
    match idioma {
        Idioma::PtBr => Cow::Borrowed(s),
        Idioma::En => ingles(s, false, 0).map(Cow::Owned).unwrap_or(Cow::Borrowed(s)),
    }
}

/// Maior texto que vale a pena olhar (o resto é base64, registro, etc.).
const MAIOR_TEXTO: usize = 2000;

/// Traduz todos os textos de um JSON (as chaves ficam como estão: são o contrato).
pub fn traduzir_json(v: &mut Value, idioma: Idioma) {
    if idioma == Idioma::PtBr {
        return;
    }
    match v {
        Value::String(s) if s.len() <= MAIOR_TEXTO => {
            if let Some(en) = ingles(s, false, 0) {
                *s = en;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| traduzir_json(x, idioma)),
        Value::Object(o) => o.values_mut().for_each(|x| traduzir_json(x, idioma)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn en(s: &str) -> String {
        traduzir(s, Idioma::En).into_owned()
    }

    #[test]
    fn tabela_consistente() {
        let mut vistos = std::collections::HashSet::new();
        for &(pt, en) in FRASES {
            assert!(vistos.insert(pt), "repetido na tabela: {pt:?}");
            assert_ne!(pt, en, "sem tradução: {pt:?}");
            if pt.contains('{') {
                montar_modelo(pt, en).unwrap();
            } else {
                assert!(!en.contains('{'), "lacuna no inglês de um texto fixo: {pt:?}");
            }
        }
    }

    /// Cada texto da tabela ainda existe no código ou nos manifestos (pega texto que mudou
    /// no português e ficou sem tradução).
    #[test]
    fn tabela_bate_com_o_codigo() {
        let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut fonte = String::new();
        let mut pastas = vec![raiz.join("crates/ignis-core/src"), raiz.join("crates/ignis-cli/src"), raiz.join("manifest")];
        while let Some(p) = pastas.pop() {
            for e in std::fs::read_dir(&p).unwrap().flatten() {
                let c = e.path();
                if c.is_dir() {
                    pastas.push(c);
                } else if c.file_name().is_some_and(|n| n != "idioma_en.rs") && c.extension().is_some_and(|x| x == "rs" || x == "json") {
                    // no Windows o checkout vem com CRLF
                    fonte.push_str(&std::fs::read_to_string(&c).unwrap().replace("\r\n", "\n"));
                }
            }
        }
        // texto quebrado em várias linhas com "\" no fim
        let mut junta = String::with_capacity(fonte.len());
        let mut linhas = fonte.split('\n').peekable();
        while let Some(l) = linhas.next() {
            match l.strip_suffix('\\') {
                Some(l) if !l.ends_with('\\') => {
                    junta.push_str(l);
                    if let Some(prox) = linhas.peek_mut() {
                        *prox = prox.trim_start();
                    }
                }
                _ => {
                    junta.push_str(l);
                    junta.push('\n');
                }
            }
        }
        let escapar = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        let faltam: Vec<&str> = FRASES
            .iter()
            .chain(TERMOS)
            .map(|(pt, _)| *pt)
            .filter(|pt| partir(pt).0.iter().any(|peca| !peca.is_empty() && !junta.contains(&escapar(peca))))
            .collect();
        assert!(faltam.is_empty(), "textos da tabela que não existem mais no código: {faltam:#?}");
    }

    #[test]
    fn exata_modelo_e_partes() {
        assert_eq!(en("Pausado"), "Paused");
        assert_eq!(
            en("Carregando Qwen3 8B no motor Processador…"),
            "Loading Qwen3 8B on the CPU engine…",
            "a parte variável também é traduzida"
        );
        assert_eq!(
            en("A transcrição ainda não foi preparada. Abra o Ignis, vá em Voz e transcrição e clique em Preparar."),
            "The transcription has not been set up yet. Open Ignis, go to Voice and transcription and click Prepare."
        );
        // lacunas nomeadas fora de ordem no inglês
        assert_eq!(
            en("O motor Vulkan não aceitou o cache de 8 bits; usando 16 bits (contexto de 8192 tokens)."),
            "The Vulkan engine did not accept the 8-bit cache; using 16 bits (context of 8192 tokens)."
        );
        // lista montada pelo Ignis
        assert_eq!(
            en("Nenhum motor conseguiu abrir o modelo. Vulkan: A porta interna do motor estava ocupada. | Processador: o motor demorou demais para ficar pronto"),
            "No engine could open the model. Vulkan: The engine's internal port was busy. | CPU: the engine took too long to get ready"
        );
    }

    #[test]
    fn o_que_nao_esta_na_tabela_passa_igual() {
        for s in ["Qwen3 8B", "/home/ana/modelo.gguf", "voz", "Olá, tudo bem?", ""] {
            assert_eq!(en(s), s);
        }
        assert_eq!(traduzir("Pausado", Idioma::PtBr), "Pausado");
    }

    #[test]
    fn json_traduz_valores_e_mantem_chaves() {
        let mut v = json!({"fase_texto": "Pausado", "lista": ["Processador", 3, {"motivo": "Funciona em qualquer computador (mais lento)"}], "nome": "Qwen3"});
        traduzir_json(&mut v, Idioma::En);
        assert_eq!(v, json!({"fase_texto": "Paused", "lista": ["CPU", 3, {"motivo": "Works on any computer (slower)"}], "nome": "Qwen3"}));
    }

    #[test]
    fn codigo_do_idioma() {
        assert_eq!(Idioma::de_texto("en-US"), Some(Idioma::En));
        assert_eq!(Idioma::de_texto("Inglês"), Some(Idioma::En));
        assert_eq!(Idioma::de_texto("pt-BR"), Some(Idioma::PtBr));
        assert_eq!(Idioma::de_texto("fr"), None);
        assert_eq!(Idioma::En.codigo(), "en");
    }
}
