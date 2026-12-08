//! Ajudantes para os testes com a placa simulada.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ignis_core::catalog::Catalog;
use ignis_core::distro::{Familia, Sistema};
use ignis_core::engine::manifest::{current_os, AssetFile, LlamaCppInfo};
use ignis_core::engine::{Backend, EngineManifest, EngineStore, Variant};
use ignis_core::gguf::{write_test_gguf, Value as GValue};
use ignis_core::gpu::{Detection, Gpu, RawSources, Vendor};
use ignis_core::paths::Paths;
use ignis_core::service::{Motor, MotorOptions, PastasLocais};
use serde_json::{json, Value};

pub const FAKE: &str = env!("CARGO_BIN_EXE_fake-llama-server");

/// Placa simulada: AMD RX 6600 (gfx1032), 8 GB, com ROCm e Vulkan disponíveis.
pub fn deteccao_simulada() -> Detection {
    let familia = if cfg!(windows) { Familia::Windows } else { Familia::Fedora };
    Detection {
        sistema: Sistema { familia, nome: "Teste".into(), versao: None, flatpak: false, appimage: false },
        arq: std::env::consts::ARCH.to_string(),
        placas: vec![Gpu {
            fabricante: Vendor::Amd,
            nome: "AMD Radeon RX 6600 (simulada)".into(),
            pci_dispositivo: Some(0x73ff),
            vram_total_mb: Some(8176),
            vram_livre_mb: Some(7800),
            driver: Some("amdgpu".into()),
            versao_driver: Some("Mesa 25.2.4 (radv)".into()),
            alvo_gfx: Some("gfx1032".into()),
            integrada: false,
            fontes: vec!["simulada".into()],
        }],
        ram_total_mb: 32000,
        ram_livre_mb: 24000,
        libs: BTreeMap::new(),
        kfd_acessivel: true,
        ferramentas: vec![],
        fontes_brutas: RawSources::default(),
    }
}

fn variante(id: &str, backend: Backend) -> Variant {
    Variant {
        id: id.into(),
        so: current_os().into(),
        arq: std::env::consts::ARCH.into(),
        backend,
        arquivos: vec![AssetFile { nome: format!("{id}.zip"), sha256: "a".repeat(64), tamanho: 1000 }],
        libs_do_sistema: vec![],
        alvos_gfx: vec!["gfx1032".into()],
        alvos_gfx_oficiais: None,
        driver_minimo: None,
        dica_falta: None,
        pacotes: None,
        nota: None,
    }
}

/// Manifesto de teste com três motores: ROCm, Vulkan e Processador.
pub fn manifesto_simulado() -> EngineManifest {
    EngineManifest {
        versao_manifesto: 1,
        llama_cpp: LlamaCppInfo { versao: "b1".into(), numero: 1, commit: "teste".into(), licenca: "MIT".into() },
        url_base: "https://exemplo.invalid/".into(),
        variantes: vec![variante("sim-rocm", Backend::Rocm), variante("sim-vulkan", Backend::Vulkan), variante("sim-cpu", Backend::Cpu)],
    }
}

pub struct Ambiente {
    pub dir: tempfile::TempDir,
    pub motor: Arc<Motor>,
    pub paths: Paths,
}

/// Comportamento de um motor simulado (vira o fake.json).
pub fn cfg(tps_geracao: f64) -> Value {
    json!({"modo": "ok", "tps_leitura": tps_geracao * 10.0, "tps_geracao": tps_geracao, "demora_subir_ms": 150})
}

pub struct Opcoes {
    pub motores: Vec<(&'static str, Value)>,
    pub config: Value,
    pub tick_ms: u64,
    pub catalog: Option<Catalog>,
    /// Tipo de instalação simulado (padrão: manual, como rodando do código).
    pub instalacao: Option<ignis_core::atualizador::Instalacao>,
    /// Embutido em outro programa (OpenMesh).
    pub embutido: bool,
    /// Senha da API (`Authorization: Bearer`).
    pub token: Option<String>,
}

impl Default for Opcoes {
    fn default() -> Self {
        Self {
            motores: vec![("sim-rocm", cfg(80.0)), ("sim-vulkan", cfg(60.0)), ("sim-cpu", cfg(10.0))],
            config: json!({}),
            tick_ms: 200,
            catalog: None,
            instalacao: None,
            embutido: false,
            token: None,
        }
    }
}

pub fn ambiente(op: Opcoes) -> Ambiente {
    // sem pastas de outros programas: os testes não enxergam o Ollama/HF do computador
    ambiente_com(op, Some(PastasLocais::default()))
}

/// Ambiente com pastas de modelos de outros programas (Ollama, Hugging Face, LM Studio) escolhidas.
pub fn ambiente_com(op: Opcoes, pastas_locais: Option<PastasLocais>) -> Ambiente {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    paths.ensure().unwrap();
    // nos testes nunca procura versão nova no GitHub
    let mut config = json!({"primeira_execucao_feita": true, "porta": free_port(), "procurar_atualizacoes": false});
    if let (Some(base), Some(extra)) = (config.as_object_mut(), op.config.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    std::fs::write(paths.config_file(), serde_json::to_vec(&config).unwrap()).unwrap();
    let manifest = manifesto_simulado();
    let store = EngineStore::new(paths.engines_dir(), paths.downloads_dir());
    for (id, c) in &op.motores {
        let mut c = c.clone();
        // contador de tokens por motor (teste do Parar)
        c["arquivo_contador"] = json!(dir.path().join(format!("{id}.tokens")));
        let v = manifest.variant(id).unwrap();
        store.install_from_files(&manifest, v, Path::new(FAKE), &[("fake.json", serde_json::to_vec(&c).unwrap().as_slice())]).unwrap();
    }
    let motor = Motor::new(
        paths.clone(),
        MotorOptions {
            detection_override: Some(deteccao_simulada()),
            tick: Duration::from_millis(op.tick_ms),
            launcher: None,
            load_timeout: Duration::from_secs(20),
            catalog_override: op.catalog,
            manifest_override: Some(manifest),
            auto_teste: false,
            extras_motor: None,
            pastas_locais,
            audio_manifest_override: Some(manifesto_audio_simulado()),
            instalacao_override: Some(op.instalacao.unwrap_or(ignis_core::atualizador::Instalacao::Manual)),
            embutido: op.embutido,
            porta_fixa: None,
            token: op.token.clone(),
        },
    );
    Ambiente { dir, motor, paths }
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

/// Cria um GGUF pequeno (de conversa ou de embeddings).
pub fn modelo_gguf(dir: &Path, nome: &str, embeddings: bool) -> PathBuf {
    let p = dir.join(format!("{nome}.gguf"));
    let mut kv = vec![
        ("general.architecture", GValue::Str("qwen3".into())),
        ("general.name", GValue::Str(nome.into())),
        ("qwen3.block_count", GValue::Int(28)),
        ("qwen3.context_length", GValue::Int(40960)),
        ("qwen3.embedding_length", GValue::Int(1024)),
        ("qwen3.attention.head_count", GValue::Int(16)),
        ("qwen3.attention.head_count_kv", GValue::Int(8)),
    ];
    if embeddings {
        kv.push(("qwen3.pooling_type", GValue::Int(3)));
    }
    write_test_gguf(&p, &kv).unwrap();
    p
}

/// Espera uma condição (com tempo-limite).
pub async fn esperar<F: Fn() -> bool>(o_que: &str, limite: Duration, f: F) {
    let t0 = Instant::now();
    while !f() {
        if t0.elapsed() > limite {
            panic!("tempo esgotado esperando: {o_que}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn avisos_texto(m: &Motor) -> String {
    m.avisos().iter().map(|a| a.texto.clone()).collect::<Vec<_>>().join("\n")
}

/// Sobe a API numa porta livre e devolve o endereço base.
pub async fn subir_api(m: &Arc<Motor>) -> String {
    let mm = m.clone();
    tokio::spawn(async move { ignis_core::api::serve(mm).await });
    let porta = m.settings().porta;
    let base = format!("http://127.0.0.1:{porta}");
    let c = cliente();
    let t0 = Instant::now();
    loop {
        if c.get(format!("{base}/motor/versao")).send().await.map(|r| r.status().is_success()).unwrap_or(false) {
            return base;
        }
        if t0.elapsed() > Duration::from_secs(10) {
            panic!("API não subiu");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn cliente() -> reqwest::Client {
    ignis_core::install_crypto_provider();
    reqwest::Client::builder().no_proxy().build().unwrap()
}

pub fn contador(amb: &Ambiente, variante: &str) -> u64 {
    std::fs::read_to_string(amb.dir.path().join(format!("{variante}.tokens"))).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// Catálogo com modelos de teste: (id, nome, arquivo, sha256, tamanho, modelo_de_teste).
pub fn catalogo_com(itens: &[(&str, &str, &str, &str, u64, bool)]) -> Catalog {
    use ignis_core::catalog::{Arquitetura, CatalogModel};
    Catalog {
        versao: 1,
        modelos: itens
            .iter()
            .map(|(id, nome, arquivo, sha, tamanho, teste)| CatalogModel {
                id: (*id).into(),
                nome: (*nome).into(),
                tipo: "conversa".into(),
                parametros_bilhoes: 0.6,
                quantizacao: "Q8_0".into(),
                repo: "teste/teste".into(),
                revisao: "abc".into(),
                arquivo: (*arquivo).into(),
                tamanho: *tamanho,
                sha256: (*sha).into(),
                licenca: "Apache-2.0".into(),
                licenca_url: "https://exemplo.invalid".into(),
                uso: "Teste".into(),
                arquitetura: Arquitetura { camadas: 28, cabecas_kv: 8, dim_k: 64, dim_v: 64, embd: 1024, contexto_max: 4096 },
                modelo_de_teste: *teste,
                uso_comercial: Some("sim".into()),
                mmproj: None,
                // nunca baixa de verdade nos testes
                url: Some("http://127.0.0.1:9/nao-existe".into()),
            })
            .collect(),
    }
}

/// Manifesto de voz e transcrição para os testes (motores Vulkan e processador deste sistema).
pub fn manifesto_audio_simulado() -> ignis_core::audio::ManifestoAudio {
    use ignis_core::audio::{ArquivoModelo, Familia, ManifestoAudio, ModeloAudio, MotorAudio};
    let so = current_os().to_string();
    let exe = |n: &str| if cfg!(windows) { format!("{n}.exe") } else { n.to_string() };
    let mut motores = Vec::new();
    for (fam, chave, servidor) in [
        (Familia::Voz, "voz", "tts-server"),
        (Familia::Transcricao, "transcricao", "whisper-server"),
        (Familia::VozComercial, "voz-comercial", "tts-server"),
        (Familia::Imagem, "imagem", "sd-server"),
    ] {
        for backend in [Backend::Vulkan, Backend::Cpu] {
            let b = if backend == Backend::Cpu { "cpu" } else { "vulkan" };
            motores.push(MotorAudio {
                id: format!("{chave}-{so}-{b}"),
                familia: fam,
                so: so.clone(),
                arq: std::env::consts::ARCH.into(),
                backend,
                executavel: exe(servidor),
                arquivo: AssetFile { nome: format!("{chave}-{b}.zip"), sha256: "b".repeat(64), tamanho: 10 },
            });
        }
    }
    let modelo = |id: &str, fam: Familia, arquivos: &[&str]| ModeloAudio {
        id: id.into(),
        familia: fam,
        nome: id.into(),
        perfis: vec!["placa-grande".into(), "placa".into(), "placa-pequena".into(), "processador".into()],
        repo: "teste/teste".into(),
        revisao: "c".repeat(40),
        arquivos: arquivos
            .iter()
            .map(|n| ArquivoModelo { nome: (*n).into(), sha256: "d".repeat(64), tamanho: 4, repo: None, revisao: None, caminho: None })
            .collect(),
        licenca: "MIT".into(),
        licenca_url: "https://exemplo.invalid".into(),
        uso_comercial: true,
        descricao: "teste".into(),
    };
    ManifestoAudio {
        versao_manifesto: 1,
        versao: "teste-1".into(),
        url_base: "http://127.0.0.1:9/nao-existe/".into(),
        motores,
        modelos: vec![
            ModeloAudio {
                licenca: "CC BY-NC 4.0 (uso não comercial)".into(),
                uso_comercial: false,
                ..modelo("voz-teste", Familia::Voz, &["base.gguf", "tok.gguf"])
            },
            modelo("whisper-teste", Familia::Transcricao, &["ggml.bin"]),
            modelo("chatterbox-teste", Familia::VozComercial, &["mtl.gguf", "codec.gguf"]),
            modelo("imagem-teste", Familia::Imagem, &["difusao.gguf", "texto.gguf", "vae.safetensors"]),
        ],
    }
}

/// Instala os motores de áudio simulados (`(id, fake.json)`) e os modelos de teste.
pub fn instalar_audio(m: &Motor, motores: &[(&str, Value)]) {
    let man = m.audio_manifest().clone();
    for (id, cfg) in motores {
        let mo = man.motores.iter().find(|x| x.id == *id).unwrap_or_else(|| panic!("motor {id} no manifesto de teste"));
        m.audio_store()
            .instalar_motor_de_arquivo(&man, mo, Path::new(FAKE), &[("fake.json", serde_json::to_vec(cfg).unwrap().as_slice())])
            .unwrap();
    }
    for mo in &man.modelos {
        let conteudos: Vec<&[u8]> = mo.arquivos.iter().map(|_| b"GGUF".as_slice()).collect();
        m.audio_store().instalar_modelo_de_arquivos(mo, &conteudos).unwrap();
    }
}
