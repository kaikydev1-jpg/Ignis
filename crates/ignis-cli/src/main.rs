//! `ignis-cli` — diagnóstico e modo sem janela.
//!
//! ignis-cli detectar        mostra a placa, os motores candidatos e a impressão digital (JSON)
//! ignis-cli servir          roda o motor e a API sem janela (Ctrl+C para sair)
//!   --pasta DIR             pasta de dados própria (igual a IGNIS_HOME)
//!   --porta N               porta da API (0 = uma livre); vale mais que a do config.json
//!   --embutido              dentro de outro programa: sem atualizador próprio nem "abrir com o
//!                           computador", e sai quando o stdin fechar (pede --pasta)
//!   --pai PID               sai quando este processo sumir
//!   --token SEGREDO         exige "Authorization: Bearer SEGREDO" (melhor: variável IGNIS_TOKEN)
//!   --idioma pt-BR|en       idioma das mensagens (ou variável IGNIS_IDIOMA); padrão: o do config.json
//! Quando a API fica pronta, imprime uma linha JSON no stdout:
//!   {"ignis":"pronto","porta":51234,"api":1,...}
//! ignis-cli gguf ARQUIVO    mostra os metadados de um modelo GGUF
//! ignis-cli ollama          lista os modelos GGUF encontrados na pasta do Ollama
//! ignis-cli versao          versões do Ignis e do llama.cpp fixado

use std::path::{Path, PathBuf};

use ignis_core::engine::{build_candidates, EngineManifest};
use ignis_core::idioma::{traduzir, Idioma};
use ignis_core::paths::Paths;
use ignis_core::service::{Motor, MotorOptions};
use serde_json::json;

const AJUDA: &str = "Uso: ignis-cli <detectar|servir|gguf ARQUIVO|ollama|versao>\n\
ignis-cli servir [--pasta DIR] [--porta N] [--embutido] [--pai PID] [--token SEGREDO] [--idioma pt-BR|en]";

#[derive(Debug, Default, PartialEq)]
struct OpcoesServir {
    pasta: Option<PathBuf>,
    porta: Option<u16>,
    embutido: bool,
    pai: Option<u32>,
    token: Option<String>,
    idioma: Option<Idioma>,
}

/// Lê `--opcao valor` ou `--opcao=valor`.
fn ler_opcoes(args: &[String]) -> Result<OpcoesServir, String> {
    let mut o = OpcoesServir::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (nome, junto) = match a.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (a.as_str(), None),
        };
        let mut valor = || junto.clone().or_else(|| it.next().cloned()).ok_or(format!("{nome} precisa de um valor"));
        match nome {
            "--pasta" => o.pasta = Some(PathBuf::from(valor()?)),
            "--porta" => o.porta = Some(valor()?.parse().map_err(|_| "--porta precisa ser um número de 0 a 65535".to_string())?),
            "--pai" => o.pai = Some(valor()?.parse().map_err(|_| "--pai precisa ser o número do processo".to_string())?),
            "--token" => o.token = Some(valor()?),
            "--idioma" => o.idioma = Some(Idioma::de_texto(&valor()?).ok_or("--idioma precisa ser pt-BR ou en")?),
            "--embutido" => o.embutido = true,
            outro => return Err(format!("opção desconhecida: {outro}")),
        }
    }
    if o.token.is_none() {
        o.token = std::env::var("IGNIS_TOKEN").ok().filter(|t| !t.is_empty());
    }
    if o.idioma.is_none() {
        o.idioma = std::env::var("IGNIS_IDIOMA").ok().and_then(|i| Idioma::de_texto(&i));
    }
    if o.embutido && o.pasta.is_none() && std::env::var_os("IGNIS_HOME").is_none() {
        return Err("--embutido precisa de --pasta (para não mexer no Ignis instalado)".into());
    }
    Ok(o)
}

/// Uma linha JSON no stdout, para o programa que abriu o Ignis.
fn linha(v: serde_json::Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Espera SIGTERM (Unix); no Windows nunca termina.
async fn sigterm() {
    #[cfg(unix)]
    {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await
}

async fn servir(o: OpcoesServir) {
    let paths = o.pasta.clone().map(Paths::under).unwrap_or_else(Paths::from_env);
    // Windows: DLLs do Visual C++ numa pasta "vcrt" ao lado do ignis-cli (como no pacote
    // ignis-cli-windows-x64.zip) vão para cada motor, como no app
    let extras = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("vcrt"))).filter(|d| d.is_dir());
    let opts = MotorOptions {
        launcher: None,
        embutido: o.embutido,
        porta_fixa: o.porta,
        token: o.token.clone(),
        idioma_fixo: o.idioma,
        extras_motor: extras,
        ..Default::default()
    };
    let motor = Motor::new(paths, opts);
    let idioma = motor.idioma();
    let tr = move |s: &str| traduzir(s, idioma).into_owned();
    motor.start_background();
    let m2 = motor.clone();
    let api = tokio::spawn(async move { ignis_core::api::serve(m2).await });

    // avisa quando a API ficar pronta (ou desiste se a porta pedida estiver ocupada)
    let (erro_tx, mut erro_rx) = tokio::sync::oneshot::channel::<()>();
    let m3 = motor.clone();
    let fixa = o.porta.is_some();
    tokio::spawn(async move {
        loop {
            match m3.api_status() {
                Ok(porta) => {
                    eprintln!("{}", tr(&format!("Ignis sem janela. API em http://127.0.0.1:{porta}/v1 — Ctrl+C para sair.")));
                    linha(json!({
                        "ignis": "pronto", "porta": porta, "api": ignis_core::consts::API_VERSION,
                        "versao": ignis_core::consts::APP_VERSION, "pid": std::process::id(),
                        "endereco": format!("http://127.0.0.1:{porta}/v1"), "token": m3.token().is_some(),
                    }));
                    return;
                }
                Err(e) if fixa && e != "iniciando" => {
                    linha(json!({"ignis": "erro", "mensagem": tr(&e)}));
                    let _ = erro_tx.send(());
                    return;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    });

    // stdin fechado (embutido) = o programa que abriu o Ignis acabou
    let (stdin_tx, stdin_rx) = tokio::sync::oneshot::channel::<()>();
    if o.embutido {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 256];
            let mut entrada = std::io::stdin();
            while matches!(entrada.read(&mut buf), Ok(n) if n > 0) {}
            let _ = stdin_tx.send(());
        });
    }
    let pai_sumiu = async {
        match o.pai {
            Some(pid) => loop {
                if !ignis_core::metricas::processo_vivo(pid) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            },
            None => std::future::pending::<()>().await,
        }
    };
    let stdin_fechou = async {
        if o.embutido {
            let _ = stdin_rx.await;
        } else {
            std::future::pending::<()>().await
        }
    };

    // Ctrl+C, SIGTERM, pai ou stdin, porta ocupada, ou versão nova pronta para instalar
    let mut saida = motor.pedido_de_saida();
    let mut falhou = false;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm() => {}
        _ = stdin_fechou => eprintln!("{}", tr("O programa que abriu o Ignis fechou a entrada: saindo.")),
        _ = pai_sumiu => eprintln!("{}", tr("O programa que abriu o Ignis terminou: saindo.")),
        // (o aviso de pronto termina e solta o canal: só um erro de verdade conta)
        Ok(()) = &mut erro_rx => falhou = true,
        _ = saida.wait_for(|c| c.is_some()) => {}
    }
    let comando = saida.borrow().clone();
    motor.shutdown_all().await;
    let _ = api.await;
    if let Some(c) = comando {
        eprintln!("{}", tr("Instalando a versão nova do Ignis…"));
        if let Err(e) = ignis_core::atualizador::rodar_separado(&c) {
            eprintln!("{}", tr(&format!("Não consegui iniciar o instalador: {e}")));
        }
    }
    if falhou {
        std::process::exit(1);
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    match cmd {
        "detectar" => {
            let m = EngineManifest::embedded();
            let det = ignis_core::gpu::detect(&m.libs_to_probe(ignis_core::engine::manifest::current_os())).await;
            let cands = build_candidates(&det, &m, None);
            let out = json!({
                "impressao_digital": det.fingerprint(),
                "placa_principal": det.principal(),
                "deteccao": det,
                "candidatos": cands,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "servir" => {
            let o = match ler_opcoes(&args[1..]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("erro: {e}\n{AJUDA}");
                    std::process::exit(2);
                }
            };
            // registro sempre no stderr: o stdout fica só com a linha JSON de pronto
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
                .init();
            servir(o).await;
        }
        "gguf" => {
            let Some(p) = args.get(1) else {
                eprintln!("{AJUDA}");
                std::process::exit(2);
            };
            match ignis_core::gguf::ModelInfo::read(Path::new(p)) {
                Ok(i) => {
                    let kv = i.kv_bytes_por_token();
                    println!("{}", serde_json::to_string_pretty(&json!({"info": i, "kv_bytes_por_token": kv})).unwrap());
                }
                Err(e) => {
                    eprintln!("erro: {e}");
                    std::process::exit(1);
                }
            }
        }
        "ollama" => {
            let lista = ignis_core::ollama::scan_all(&[]);
            println!("{}", serde_json::to_string_pretty(&lista).unwrap());
        }
        "versao" | "--version" | "-V" => {
            let m = EngineManifest::embedded();
            println!(
                "Ignis {} (API {}) — llama.cpp {}",
                ignis_core::consts::APP_VERSION,
                ignis_core::consts::API_VERSION,
                m.llama_cpp.versao
            );
        }
        _ => {
            eprintln!("{AJUDA}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn le_as_opcoes_do_servir() {
        let o =
            ler_opcoes(&a(&["--pasta", "/tmp/x", "--porta=0", "--embutido", "--pai", "42", "--token", "s3", "--idioma", "en"])).unwrap();
        assert_eq!(
            o,
            OpcoesServir {
                pasta: Some(PathBuf::from("/tmp/x")),
                porta: Some(0),
                embutido: true,
                pai: Some(42),
                token: Some("s3".into()),
                idioma: Some(Idioma::En)
            }
        );
        assert!(ler_opcoes(&a(&["--porta", "70000"])).is_err());
        assert!(ler_opcoes(&a(&["--porta"])).is_err());
        assert!(ler_opcoes(&a(&["--voar"])).is_err());
        assert!(ler_opcoes(&a(&["--idioma", "klingon"])).is_err());
        if std::env::var_os("IGNIS_HOME").is_none() {
            assert!(ler_opcoes(&a(&["--embutido"])).unwrap_err().contains("--pasta"));
        }
    }
}
