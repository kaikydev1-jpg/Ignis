//! O coração do Ignis: estado central compartilhado entre a API, a janela e a
//! bandeja. Carrega/descarrega modelos, cai para o próximo motor quando um
//! falha, descarrega sozinho depois de um tempo parado, cuida dos downloads,
//! da preparação (motores + modelo de teste) e do teste de velocidade.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::autostart::{self, Launcher};
use crate::benchmark::{self, BenchResult};
use crate::budget::{self, Plano, Recursos};
use crate::catalog::Catalog;
use crate::config::{Settings, SettingsPatch};
use crate::consts::{API_VERSION, APP_NAME, APP_VERSION, URL_ATUALIZACOES};
use crate::download::{self, DownloadError, Progress};
use crate::engine::{build_candidates, Backend, Candidate, EngineManifest, EngineStore, VARIANTE_PROPRIA};
use crate::gpu::{self, Detection};
use crate::models::{InstalledModel, Origem, Registry, RemoveOutcome};
use crate::ollama;
use crate::paths::Paths;
use crate::supervisor::{self, Server};
use crate::updates::{self, UpdateCheck};
use crate::util::{now_millis, now_unix};

#[path = "service_atualizacao.rs"]
mod atualizacao_svc;
#[path = "service_audio.rs"]
mod audio_svc;
pub use audio_svc::{AudioInfo, AudioUso};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fase {
    Parado,
    Carregando,
    Pronto,
    Pausado,
    Testando,
    Preparando,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aviso {
    pub quando: u64,
    /// "info", "aviso" ou "erro"
    pub nivel: String,
    pub texto: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Velocidade {
    pub leitura_tps: Option<f64>,
    pub geracao_tps: Option<f64>,
    pub quando: u64,
}

/// Maior modelo usado no teste de velocidade geral.
const TAMANHO_MAX_TESTE: u64 = 2_200_000_000;

/// Respostas mais curtas que isso não entram na conta de velocidade do modelo.
const MIN_TOKENS_MEDIDA: u64 = 16;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TesteSalvo {
    pub fingerprint: String,
    pub llama_cpp: String,
    pub quando: u64,
    pub resultados: Vec<BenchResult>,
    pub ordem: Vec<String>,
    /// Tamanho do modelo usado no teste: o teste só vale para modelos parecidos.
    #[serde(default)]
    pub tamanho_modelo: Option<u64>,
    #[serde(default)]
    pub modelo_nome: Option<String>,
}

/// Velocidades medidas com um modelo específico, por motor (uso real ou teste com o modelo).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MedidasModelo {
    pub fingerprint: String,
    /// tokens/s escrevendo, por variante.
    pub por_motor: HashMap<String, f64>,
    pub quando: u64,
    /// Resultado completo do último "Testar com este modelo".
    pub teste: Option<Vec<BenchResult>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EstadoPersistido {
    pub teste: Option<TesteSalvo>,
    pub falhas: HashMap<String, u32>,
    pub ultima_verificacao: u64,
    /// Velocidade de cada modelo em cada motor.
    pub medidas: HashMap<String, MedidasModelo>,
    /// Contexto e cache pedidos para cada modelo (valem também quando ele recarrega).
    pub opcoes_modelo: HashMap<String, OpcoesModelo>,
}

/// Contexto e tipo de cache pedidos para um modelo (None = segue a configuração geral).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpcoesModelo {
    pub contexto: Option<u32>,
    pub cache_kv: Option<budget::CacheKv>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CarregadoInfo {
    pub modelo_id: String,
    pub modelo_nome: String,
    pub variante: String,
    pub backend: Backend,
    pub motor_nome: String,
    pub base_url: String,
    pub plano: Plano,
    pub embeddings: bool,
    pub desde: u64,
    /// Por que este motor foi escolhido para este modelo.
    pub motivo: String,
    /// Contexto que o llama-server abriu de fato (n_ctx).
    pub contexto_carregado: u32,
    /// Máximo do treino do modelo.
    pub contexto_max: u32,
    /// Maior contexto que caberia na memória livre antes de carregar, com o cache em uso.
    pub contexto_possivel: Option<u32>,
    /// Tipo do cache em uso (pode ser f16 mesmo pedindo q8_0, se o motor não aceitou).
    pub cache_kv: budget::CacheKv,
    /// Atenção rápida ligada (lido do registro do llama-server; None = ele não disse).
    pub atencao_rapida: Option<bool>,
    /// Memória livre depois de carregar: da placa, ou da RAM no processador.
    pub vram_livre_bytes: Option<u64>,
    /// Memória que o cache de contexto ocupa (lida do registro do llama-server).
    pub memoria_cache_bytes: Option<u64>,
    /// O que foi pedido (para saber se precisa recarregar quando o pedido muda).
    pub pedido: budget::PedidoContexto,
}

struct Loaded {
    server: Server,
    info: CarregadoInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tarefa {
    pub id: String,
    /// "modelo", "motor", "importacao", "atualizacao"
    pub tipo: String,
    pub nome: String,
    pub baixado: u64,
    pub total: Option<u64>,
    /// "andamento", "pausada", "erro", "concluida"
    pub estado: String,
    pub erro: Option<String>,
    pub atualizado: u64,
    #[serde(skip)]
    cancel: CancellationToken,
}

#[derive(Debug, thiserror::Error)]
pub enum MotorError {
    #[error("O Ignis está pausado. Clique em Retomar no ícone perto do relógio.")]
    Pausado,
    #[error("O modelo \"{0}\" não está instalado. Veja os modelos instalados em /v1/models.")]
    ModeloNaoEncontrado(String),
    #[error("O arquivo do modelo \"{0}\" sumiu do disco. Remova-o da lista e baixe de novo.")]
    ArquivoSumiu(String),
    #[error("Nenhum motor instalado ainda. Abra o Ignis e clique em \"Preparar\".")]
    SemMotor,
    #[error("Nenhum modelo instalado. Abra o Ignis e baixe um modelo na seção Modelos.")]
    SemModelo,
    #[error("{0}")]
    Falhou(String),
    #[error("{0}")]
    Ocupado(String),
    #[error("{0}")]
    Invalido(String),
    #[error("{0}")]
    AudioNaoPreparado(String),
    #[error("{0}")]
    Reservada(String),
    #[error("{0}")]
    LicencaNaoComercial(String),
}

impl MotorError {
    pub fn status(&self) -> u16 {
        match self {
            MotorError::ModeloNaoEncontrado(_) => 404,
            MotorError::Invalido(_) => 400,
            MotorError::Ocupado(_) => 409,
            MotorError::Pausado
            | MotorError::SemMotor
            | MotorError::SemModelo
            | MotorError::AudioNaoPreparado(_)
            | MotorError::Reservada(_) => 503,
            MotorError::ArquivoSumiu(_) | MotorError::Falhou(_) => 500,
            MotorError::LicencaNaoComercial(_) => 403,
        }
    }
    pub fn codigo(&self) -> &'static str {
        match self {
            MotorError::Pausado => "ignis_pausado",
            MotorError::ModeloNaoEncontrado(_) => "model_not_found",
            MotorError::ArquivoSumiu(_) => "arquivo_sumiu",
            MotorError::SemMotor => "sem_motor",
            MotorError::SemModelo => "sem_modelo",
            MotorError::Falhou(_) => "motor_falhou",
            MotorError::Ocupado(_) => "ocupado",
            MotorError::Invalido(_) => "invalid_request_error",
            MotorError::AudioNaoPreparado(_) => "audio_nao_preparado",
            MotorError::Reservada(_) => "placa_reservada",
            MotorError::LicencaNaoComercial(_) => "licenca_nao_comercial",
        }
    }
}

/// Opções de criação (os testes usam para simular placa e acelerar o relógio).
pub struct MotorOptions {
    /// Usa esta detecção em vez de olhar o sistema (placa simulada).
    pub detection_override: Option<Detection>,
    /// Intervalo da vigia (quedas, descarregar por tempo).
    pub tick: Duration,
    /// Como abrir o Ignis no login (None = não mexe no autostart).
    pub launcher: Option<Launcher>,
    /// Tempo máximo para um modelo carregar.
    pub load_timeout: Duration,
    /// Catálogo alternativo (testes).
    pub catalog_override: Option<Catalog>,
    /// Manifesto de motores alternativo (testes).
    pub manifest_override: Option<EngineManifest>,
    /// Testar a velocidade sozinho quando a placa/driver mudar (desligado nos testes).
    pub auto_teste: bool,
    /// Arquivos copiados para cada pasta de motor (Windows: DLLs do Visual C++).
    pub extras_motor: Option<PathBuf>,
    /// Onde procurar modelos já baixados por outros programas (None = pastas do sistema).
    pub pastas_locais: Option<PastasLocais>,
    /// Manifesto de voz e transcrição alternativo (testes).
    pub audio_manifest_override: Option<crate::audio::ManifestoAudio>,
    /// Tipo de instalação (testes); None = descobre sozinho.
    pub instalacao_override: Option<crate::atualizador::Instalacao>,
    /// Embutido em outro programa (`ignis-cli servir --embutido`): sem atualizador próprio,
    /// sem "abrir com o computador"; quem hospeda troca o binário.
    pub embutido: bool,
    /// Porta fixa da API (0 = o sistema escolhe uma livre); ignora a porta do `config.json`.
    pub porta_fixa: Option<u16>,
    /// Exige `Authorization: Bearer <token>` em todas as rotas.
    pub token: Option<String>,
}

/// Pastas de modelos de outros programas (Ollama, Hugging Face, LM Studio).
#[derive(Debug, Clone, Default)]
pub struct PastasLocais {
    pub ollama: Vec<PathBuf>,
    pub hugging_face: Option<PathBuf>,
    pub lm_studio: Vec<PathBuf>,
    /// Pastas de dados do Ignis instalado normalmente (lidas pelo `modelos.json` dele).
    pub ignis: Vec<PathBuf>,
}

impl PastasLocais {
    pub fn do_sistema() -> Self {
        Self {
            ollama: crate::ollama::default_dirs(),
            hugging_face: crate::locais::pasta_hugging_face(),
            lm_studio: crate::locais::pastas_lm_studio(),
            ignis: crate::locais::pastas_ignis(),
        }
    }
}

impl Default for MotorOptions {
    fn default() -> Self {
        Self {
            detection_override: None,
            tick: Duration::from_secs(1),
            launcher: Launcher::detect(),
            load_timeout: Duration::from_secs(600),
            catalog_override: None,
            manifest_override: None,
            auto_teste: true,
            extras_motor: None,
            pastas_locais: None,
            audio_manifest_override: None,
            instalacao_override: None,
            embutido: false,
            porta_fixa: None,
            token: None,
        }
    }
}

pub struct Motor {
    pub paths: Paths,
    settings: RwLock<Settings>,
    http: reqwest::Client,
    local: reqwest::Client,
    manifest: RwLock<EngineManifest>,
    catalog: RwLock<Catalog>,
    store: EngineStore,
    detection: RwLock<Option<Detection>>,
    detection_override: Option<Detection>,
    pastas_locais: Option<PastasLocais>,
    audio_man: crate::audio::ManifestoAudio,
    audio_store: crate::audio::AudioStore,
    /// Um servidor por família (voz, transcrição, voz comercial, imagem).
    audio_slots: [tokio::sync::Mutex<Option<audio_svc::AudioRodando>>; 4],
    audio_info: RwLock<HashMap<crate::audio::Familia, AudioInfo>>,
    audio_falhas: Mutex<HashSet<String>>,
    audio_uso: Mutex<HashMap<crate::audio::Familia, (std::time::Instant, usize)>>,
    estado: Mutex<EstadoPersistido>,
    registry: Mutex<Registry>,
    /// Dois lugares: [conversa, embeddings] (o cérebro e a busca por significado juntos, quando cabe).
    loaded: [tokio::sync::Mutex<Option<Loaded>>; 2],
    snapshot: [RwLock<Option<CarregadoInfo>>; 2],
    /// Um carregamento por vez (os dois lugares leem a memória livre da placa).
    carga: tokio::sync::Mutex<()>,
    /// Conversas usando cada lugar agora.
    ativos_slot: [AtomicUsize; 2],
    /// Placa reservada para outro programa (pedido da Fornalha).
    reserva: RwLock<Option<Reserva>>,
    fase: RwLock<(Fase, String)>,
    paused: AtomicBool,
    avisos: Mutex<VecDeque<Aviso>>,
    velocidade: RwLock<Option<Velocidade>>,
    /// Quanto tempo levou o último carregamento, etapa por etapa.
    ultimo_carregamento: RwLock<Option<Value>>,
    last_activity: AtomicU64,
    ativos: AtomicUsize,
    requests: Mutex<HashMap<u64, CancellationToken>>,
    next_req: AtomicU64,
    tarefas: Mutex<HashMap<String, Tarefa>>,
    session_failed: Mutex<HashSet<String>>,
    /// Motores em que o cache de 8 bits ou a atenção rápida falharam nesta sessão.
    q8_falhou: Mutex<HashSet<String>>,
    fa_falhou: Mutex<HashSet<String>>,
    avisou_fa: Mutex<HashSet<String>>,
    update_info: RwLock<Option<UpdateCheck>>,
    instalacao: crate::atualizador::Instalacao,
    /// Comando de instalação da versão nova: quem hospeda o Ignis fecha tudo e roda.
    saida: watch::Sender<Option<crate::atualizador::Comando>>,
    api_status: RwLock<Result<u16, String>>,
    porta_tx: watch::Sender<u16>,
    mudancas: watch::Sender<u64>,
    launcher: Option<Launcher>,
    tick: Duration,
    load_timeout: Duration,
    background: AtomicBool,
    bench_running: AtomicBool,
    auto_teste: bool,
    hf_token: RwLock<Option<String>>,
    hf_nome: RwLock<Option<String>>,
    embutido: bool,
    porta_fixa: Option<u16>,
    token: Option<String>,
    /// Memória e processador medidos na hora (para `/motor/estado`).
    ao_vivo: tokio::sync::Mutex<crate::metricas::Medidor>,
    ao_vivo_json: RwLock<Option<Value>>,
    pub shutdown: CancellationToken,
}

/// Guarda de uma requisição: conta conversas ativas e marca atividade.
pub struct RequestGuard {
    motor: Arc<Motor>,
    pub id: u64,
    pub cancel: CancellationToken,
    ativo: Option<usize>,
}

impl RequestGuard {
    /// Marca que a conversa começou a usar o modelo carregado (de conversa ou de embeddings).
    pub fn activate(&mut self, embeddings: bool) {
        if self.ativo.is_none() {
            let s = slot(embeddings);
            self.ativo = Some(s);
            self.motor.ativos.fetch_add(1, Ordering::SeqCst);
            self.motor.ativos_slot[s].fetch_add(1, Ordering::SeqCst);
            self.motor.touch();
        }
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let Some(s) = self.ativo {
            self.motor.ativos.fetch_sub(1, Ordering::SeqCst);
            self.motor.ativos_slot[s].fetch_sub(1, Ordering::SeqCst);
        }
        self.motor.requests.lock().unwrap().remove(&self.id);
        self.motor.touch();
        self.motor.bump();
    }
}

/// Lugar de conversa e lugar de embeddings.
pub const SLOT_CONVERSA: usize = 0;
pub const SLOT_EMBEDDINGS: usize = 1;

pub fn slot(embeddings: bool) -> usize {
    if embeddings {
        SLOT_EMBEDDINGS
    } else {
        SLOT_CONVERSA
    }
}

/// Placa reservada para outro programa: o Ignis descarrega tudo e não carrega nada até acabar.
#[derive(Debug, Clone, Serialize)]
pub struct Reserva {
    /// Memória de vídeo que o outro programa disse que vai usar (MB), se disse.
    pub mb: Option<u64>,
    pub desde: u64,
    /// Fim da reserva (Unix, segundos).
    pub ate: u64,
}

/// Maior reserva aceita (minutos).
pub const RESERVA_MAX_MIN: u64 = 240;

fn is_model_specific(motivo: &str) -> bool {
    motivo.contains("arquivo do modelo") || motivo.contains("não reconhece")
}

impl Motor {
    pub fn new(paths: Paths, opts: MotorOptions) -> Arc<Self> {
        crate::install_crypto_provider();
        let _ = paths.ensure();
        let mut settings: Settings = crate::paths::read_json(&paths.config_file()).unwrap_or_default();
        settings.sanitize();
        if opts.embutido {
            settings.abrir_com_computador = false;
            settings.procurar_atualizacoes = false;
        }
        let manifest = opts.manifest_override.unwrap_or_else(|| EngineManifest::load(&paths.engines_manifest_override()));
        let catalog = opts.catalog_override.unwrap_or_else(|| Catalog::load(&paths.catalog_override()));
        let estado: EstadoPersistido = crate::paths::read_json(&paths.state_file()).unwrap_or_default();
        let registry = Registry::load(paths.models_registry());
        let (porta_tx, _) = watch::channel(settings.porta);
        let (mudancas, _) = watch::channel(0);
        Arc::new(Self {
            store: EngineStore::new(paths.engines_dir(), paths.downloads_dir()).with_extras(opts.extras_motor.clone()),
            http: download::http_client(),
            local: supervisor::local_client(),
            settings: RwLock::new(settings.clone()),
            manifest: RwLock::new(manifest),
            catalog: RwLock::new(catalog),
            detection: RwLock::new(opts.detection_override.clone()),
            detection_override: opts.detection_override,
            pastas_locais: opts.pastas_locais,
            audio_man: opts.audio_manifest_override.unwrap_or_else(crate::audio::ManifestoAudio::embutido),
            audio_store: crate::audio::AudioStore::new(paths.data_dir.join("audio"), paths.downloads_dir(), opts.extras_motor.clone()),
            audio_slots: std::array::from_fn(|_| tokio::sync::Mutex::new(None)),
            audio_info: RwLock::new(HashMap::new()),
            audio_falhas: Mutex::new(HashSet::new()),
            audio_uso: Mutex::new(HashMap::new()),
            estado: Mutex::new(estado),
            registry: Mutex::new(registry),
            loaded: [tokio::sync::Mutex::new(None), tokio::sync::Mutex::new(None)],
            snapshot: [RwLock::new(None), RwLock::new(None)],
            carga: tokio::sync::Mutex::new(()),
            ativos_slot: [AtomicUsize::new(0), AtomicUsize::new(0)],
            reserva: RwLock::new(None),
            fase: RwLock::new((Fase::Parado, String::new())),
            paused: AtomicBool::new(false),
            avisos: Mutex::new(VecDeque::new()),
            velocidade: RwLock::new(None),
            ultimo_carregamento: RwLock::new(None),
            last_activity: AtomicU64::new(now_millis()),
            ativos: AtomicUsize::new(0),
            requests: Mutex::new(HashMap::new()),
            next_req: AtomicU64::new(1),
            tarefas: Mutex::new(HashMap::new()),
            session_failed: Mutex::new(HashSet::new()),
            q8_falhou: Mutex::new(HashSet::new()),
            fa_falhou: Mutex::new(HashSet::new()),
            avisou_fa: Mutex::new(HashSet::new()),
            update_info: RwLock::new(None),
            instalacao: opts.instalacao_override.clone().unwrap_or_else(crate::atualizador::detectar),
            saida: watch::channel(None).0,
            api_status: RwLock::new(Err("iniciando".into())),
            porta_tx,
            mudancas,
            launcher: opts.launcher,
            tick: opts.tick,
            load_timeout: opts.load_timeout,
            background: AtomicBool::new(false),
            bench_running: AtomicBool::new(false),
            auto_teste: opts.auto_teste,
            hf_token: RwLock::new(if opts.embutido { None } else { crate::hub::load_token(&paths.config_dir) }),
            hf_nome: RwLock::new(None),
            embutido: opts.embutido,
            porta_fixa: opts.porta_fixa,
            token: opts.token.filter(|t| !t.is_empty()),
            ao_vivo: tokio::sync::Mutex::new(crate::metricas::Medidor::default()),
            ao_vivo_json: RwLock::new(None),
            shutdown: CancellationToken::new(),
            paths,
        })
    }

    // ---------- pequenos utilitários ----------

    fn bump(&self) {
        self.mudancas.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Avisa quem quiser saber (bandeja) que algo mudou.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.mudancas.subscribe()
    }

    pub fn porta_rx(&self) -> watch::Receiver<u16> {
        self.porta_tx.subscribe()
    }

    /// Porta pedida na linha de comando (0 = livre), que vale mais que a do `config.json`.
    pub fn porta_fixa(&self) -> Option<u16> {
        self.porta_fixa
    }

    pub fn embutido(&self) -> bool {
        self.embutido
    }

    /// Senha exigida pela API (`Authorization: Bearer`), se houver.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn touch(&self) {
        self.last_activity.store(now_millis(), Ordering::SeqCst);
    }

    pub fn aviso(&self, nivel: &str, texto: impl Into<String>) {
        let texto = texto.into();
        match nivel {
            "erro" => tracing::error!("{texto}"),
            "aviso" => tracing::warn!("{texto}"),
            _ => tracing::info!("{texto}"),
        }
        let mut a = self.avisos.lock().unwrap();
        if a.len() >= 30 {
            a.pop_front();
        }
        a.push_back(Aviso { quando: now_unix(), nivel: nivel.into(), texto });
        drop(a);
        self.bump();
    }

    pub fn avisos(&self) -> Vec<Aviso> {
        self.avisos.lock().unwrap().iter().cloned().collect()
    }

    fn set_fase(&self, f: Fase, texto: impl Into<String>) {
        *self.fase.write().unwrap() = (f, texto.into());
        self.bump();
    }

    pub fn fase(&self) -> (Fase, String) {
        let f = self.fase.read().unwrap().clone();
        if self.paused.load(Ordering::SeqCst) && matches!(f.0, Fase::Parado | Fase::Pronto) {
            return (Fase::Pausado, "Pausado".into());
        }
        f
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn manifest(&self) -> EngineManifest {
        self.manifest.read().unwrap().clone()
    }

    pub fn catalog(&self) -> Catalog {
        self.catalog.read().unwrap().clone()
    }

    /// O modelo de conversa carregado (ou, sem ele, o de embeddings).
    pub fn loaded_info(&self) -> Option<CarregadoInfo> {
        self.loaded_info_de(false).or_else(|| self.loaded_info_de(true))
    }

    /// O modelo carregado no lugar de conversa (`false`) ou de embeddings (`true`).
    pub fn loaded_info_de(&self, embeddings: bool) -> Option<CarregadoInfo> {
        self.snapshot[slot(embeddings)].read().unwrap().clone()
    }

    /// Todos os modelos carregados agora (até dois: conversa e embeddings).
    pub fn carregados(&self) -> Vec<CarregadoInfo> {
        self.snapshot.iter().filter_map(|s| s.read().unwrap().clone()).collect()
    }

    pub(crate) fn carregados_json(&self) -> Value {
        json!(self
            .carregados()
            .iter()
            .map(|i| json!({
                "id": i.modelo_id, "nome": i.modelo_nome, "embeddings": i.embeddings, "motor": i.variante,
                "memoria_placa_mb": i.plano.memoria_placa_mb, "memoria_ram_mb": i.plano.memoria_ram_mb,
                "contexto_carregado": i.contexto_carregado, "desde": i.desde,
            }))
            .collect::<Vec<_>>())
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn ativos(&self) -> usize {
        self.ativos.load(Ordering::SeqCst)
    }

    pub fn set_api_status(&self, s: Result<u16, String>) {
        *self.api_status.write().unwrap() = s;
        self.bump();
    }

    pub fn api_status(&self) -> Result<u16, String> {
        self.api_status.read().unwrap().clone()
    }

    pub fn installed_models(&self) -> Vec<InstalledModel> {
        self.registry.lock().unwrap().modelos.clone()
    }

    fn save_estado(&self) {
        let e = self.estado.lock().unwrap().clone();
        if let Err(err) = crate::paths::write_json(&self.paths.state_file(), &e) {
            tracing::warn!("não consegui gravar estado: {err}");
        }
    }

    // ---------- inicialização e vigia ----------

    /// Inicia as tarefas de fundo (detecção, vigia de quedas e de tempo parado).
    pub fn start_background(self: &Arc<Self>) {
        if self.background.swap(true, Ordering::SeqCst) {
            return;
        }
        // "abrir com o computador": ligado por padrão; a cada início regrava a
        // entrada com o caminho atual (o AppImage pode ter mudado de lugar).
        {
            let mut s = self.settings.write().unwrap();
            if s.abrir_com_computador && !self.embutido {
                if let Some(l) = &self.launcher {
                    if let Err(e) = autostart::set(true, Some(l)) {
                        tracing::warn!("autostart: {e}");
                    }
                }
            }
            if !s.primeira_execucao_feita {
                s.primeira_execucao_feita = true;
                let _ = crate::paths::write_json(&self.paths.config_file(), &*s);
            }
        }
        let me = self.clone();
        tokio::spawn(async move {
            let det = me.detect_now().await;
            me.after_detection(&det).await;
        });
        let me = self.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(me.tick);
            iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = me.shutdown.cancelled() => break,
                    _ = iv.tick() => me.watch_once().await,
                }
            }
        });
    }

    /// Depois de detectar: se a placa/driver mudou e já temos tudo, testa de novo sozinho.
    async fn after_detection(self: &Arc<Self>, det: &Detection) {
        if !self.auto_teste {
            return;
        }
        let teste_atual = self.bench_is_current(det);
        let tem_teste_antigo = self.estado.lock().unwrap().teste.is_some();
        if teste_atual {
            return;
        }
        let plan = self.preparation_plan();
        if plan["total"].as_u64() == Some(0) && plan["motores"].as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            if tem_teste_antigo {
                self.aviso("info", "A placa ou o driver mudou. Testando os motores de novo…");
            }
            self.run_benchmark();
        } else if tem_teste_antigo {
            self.aviso("aviso", "A placa ou o driver mudou. Clique em \"Preparar\" para baixar o motor certo e testar de novo.");
        }
    }

    async fn watch_once(self: &Arc<Self>) {
        // 0) voz e transcrição: queda e descarregar quando parado
        self.vigiar_audio().await;
        // 1) queda do motor (em cada lugar: conversa e embeddings)
        for sl in [SLOT_CONVERSA, SLOT_EMBEDDINGS] {
            let mut crashed: Option<(CarregadoInfo, Vec<String>, Option<i32>)> = None;
            if let Ok(mut g) = self.loaded[sl].try_lock() {
                if let Some(l) = g.as_mut() {
                    if let Some(status) = l.server.exited() {
                        crashed = Some((l.info.clone(), l.server.log_tail(80), status.code()));
                        *g = None;
                    }
                }
            }
            if let Some((info, log, code)) = crashed {
                *self.snapshot[sl].write().unwrap() = None;
                if self.carregados().is_empty() {
                    self.set_fase(Fase::Parado, "");
                }
                let motivo = supervisor::classify_failure(&log, code);
                self.mark_failed(&info.variante);
                let proximo = self.engine_order().into_iter().map(|(c, _)| c).find(|c| c.variante != info.variante);
                match &proximo {
                    Some(p) => {
                        self.aviso("aviso", format!("O motor {} parou de repente ({motivo}) Passei para {}.", info.motor_nome, p.nome))
                    }
                    None => self.aviso("erro", format!("O motor {} parou de repente ({motivo})", info.motor_nome)),
                }
                if proximo.is_some() && !self.is_paused() && self.reserva_ativa().is_none() {
                    let me = self.clone();
                    tokio::spawn(async move {
                        if let Err(e) = me.ensure_loaded(&info.modelo_id).await {
                            me.aviso("erro", format!("Não consegui recarregar o modelo: {e}"));
                        }
                    });
                }
            }
        }
        // 2) descarregar depois de um tempo parado
        let limite = self.settings().descarregar_apos_seg;
        let parado_ms = now_millis().saturating_sub(self.last_activity.load(Ordering::SeqCst));
        if limite > 0 && parado_ms >= limite * 1000 {
            for sl in [SLOT_CONVERSA, SLOT_EMBEDDINGS] {
                if self.ativos_slot[sl].load(Ordering::SeqCst) > 0 || self.snapshot[sl].read().unwrap().is_none() {
                    continue;
                }
                if let Ok(mut g) = self.loaded[sl].try_lock() {
                    if let Some(mut l) = g.take() {
                        l.server.stop().await;
                        *self.snapshot[sl].write().unwrap() = None;
                        if self.carregados().is_empty() {
                            self.set_fase(Fase::Parado, "");
                        }
                        let min = limite / 60;
                        let quanto = if min >= 1 { format!("{min} min") } else { format!("{limite} s") };
                        self.aviso(
                            "info",
                            format!("Modelo {} descarregado depois de {quanto} parado, para liberar a placa.", l.info.modelo_nome),
                        );
                    }
                }
            }
        }
        // 2b) reserva da placa que acabou
        self.reserva_ativa();
        // 3) procura versão nova uma vez por dia (a pessoa pode desligar)
        if self.settings().procurar_atualizacoes {
            let ultima = self.estado.lock().unwrap().ultima_verificacao;
            if now_unix().saturating_sub(ultima) > 24 * 3600 {
                self.estado.lock().unwrap().ultima_verificacao = now_unix();
                self.save_estado();
                let me = self.clone();
                tokio::spawn(async move {
                    let _ = me.check_updates().await;
                });
            }
        }
        // 4) limpa tarefas concluídas antigas
        let agora = now_unix();
        self.tarefas.lock().unwrap().retain(|_, t| !(t.estado == "concluida" && agora.saturating_sub(t.atualizado) > 120));
    }

    // ---------- detecção e motores ----------

    pub async fn detect_now(&self) -> Detection {
        if let Some(d) = &self.detection_override {
            return d.clone();
        }
        let libs = self.manifest().libs_to_probe(crate::engine::manifest::current_os());
        let mut det = gpu::detect(&libs).await;
        // VRAM desconhecida (ex.: NVIDIA no Flatpak): pergunta ao próprio motor instalado
        if det.placas.iter().any(|g| g.vram_total_mb.is_none() && g.fabricante != gpu::Vendor::Outro) {
            let exe = self
                .candidates_for(&det)
                .into_iter()
                .filter(|c| c.disponivel && c.backend.usa_placa() && c.backend != Backend::Proprio)
                .find_map(|c| self.engine_exe(&c.variante));
            if let Some(exe) = exe {
                let exe_s = exe.to_string_lossy().into_owned();
                if let Some(out) = gpu::run_tool_all(&exe_s, &["--list-devices"], Duration::from_secs(15)).await {
                    gpu::apply_llama_devices(&mut det.placas, &gpu::parse::parse_list_devices(&out));
                }
            }
        }
        *self.detection.write().unwrap() = Some(det.clone());
        self.bump();
        det
    }

    pub fn detection(&self) -> Option<Detection> {
        self.detection.read().unwrap().clone()
    }

    pub fn candidates(&self) -> Vec<Candidate> {
        let Some(det) = self.detection() else { return Vec::new() };
        self.candidates_for(&det)
    }

    fn candidates_for(&self, det: &Detection) -> Vec<Candidate> {
        let proprio = self.settings().llama_server_proprio;
        build_candidates(det, &self.manifest(), proprio.as_deref())
    }

    fn bench_is_current(&self, det: &Detection) -> bool {
        let fp = det.fingerprint();
        let versao = self.manifest().llama_cpp.versao;
        self.estado.lock().unwrap().teste.as_ref().map(|t| t.fingerprint == fp && t.llama_cpp == versao).unwrap_or(false)
    }

    fn mark_failed(&self, variante: &str) {
        self.session_failed.lock().unwrap().insert(variante.to_string());
        *self.estado.lock().unwrap().falhas.entry(variante.to_string()).or_insert(0) += 1;
        self.save_estado();
    }

    /// Executável de uma variante, se estiver instalada.
    pub fn engine_exe(&self, variante: &str) -> Option<PathBuf> {
        if variante == VARIANTE_PROPRIA {
            return self.settings().llama_server_proprio.filter(|p| p.is_file());
        }
        let m = self.manifest();
        let v = m.variant(variante)?;
        self.store.installed(&m, v).map(|e| e.executavel)
    }

    /// Candidatos disponíveis e instalados, na ordem em que serão tentados.
    pub fn engine_order(&self) -> Vec<(Candidate, PathBuf)> {
        let Some(det) = self.detection() else { return Vec::new() };
        let s = self.settings();
        let cands: Vec<Candidate> =
            build_candidates(&det, &self.manifest(), s.llama_server_proprio.as_deref()).into_iter().filter(|c| c.disponivel).collect();
        let ordem_teste =
            if self.bench_is_current(&det) { self.estado.lock().unwrap().teste.as_ref().map(|t| t.ordem.clone()) } else { None };
        let failed = self.session_failed.lock().unwrap().clone();
        type Chave = (bool, bool, u32, u8);
        let mut v: Vec<(Candidate, PathBuf, Chave)> = cands
            .into_iter()
            .filter_map(|c| {
                let exe = self.engine_exe(&c.variante)?;
                let pos = match &ordem_teste {
                    Some(o) => o.iter().position(|x| *x == c.variante).map(|p| p as u32).unwrap_or(2000),
                    None => c.backend.prioridade() as u32,
                };
                let forcado = s.motor_forcado.as_deref() == Some(c.variante.as_str());
                let key = (failed.contains(&c.variante), !forcado, pos, c.backend.prioridade());
                Some((c, exe, key))
            })
            .collect();
        v.sort_by_key(|x| x.2);
        v.into_iter().map(|(c, e, _)| (c, e)).collect()
    }

    /// Velocidades já medidas com este modelo nesta máquina (vazio se a placa mudou).
    pub fn medidas_do_modelo(&self, model_id: &str) -> HashMap<String, f64> {
        let Some(det) = self.detection() else { return HashMap::new() };
        let fp = det.fingerprint();
        self.estado.lock().unwrap().medidas.get(model_id).filter(|m| m.fingerprint == fp).map(|m| m.por_motor.clone()).unwrap_or_default()
    }

    /// Ordem dos motores para um modelo específico (veja `escolha`): a placa vem
    /// antes quando o modelo cabe nela, mesmo que o teste pequeno tenha dado o
    /// processador; medidas com o próprio modelo valem mais que tudo.
    pub fn engine_order_for(&self, model: &InstalledModel, det: &Detection) -> (Vec<(Candidate, PathBuf)>, crate::escolha::Motivo) {
        let base = self.engine_order();
        let s = self.settings();
        let teste = if self.bench_is_current(det) { self.bench() } else { None };
        let failed = self.session_failed.lock().unwrap().clone();
        let principal = det.principal().cloned();
        let shape = model.shape();
        let opcoes: Vec<crate::escolha::Opcao> = base
            .iter()
            .map(|(c, _)| {
                let pos = match &teste {
                    Some(t) => t.ordem.iter().position(|x| *x == c.variante).map(|p| p as u32).unwrap_or(2000),
                    None => c.backend.prioridade() as u32,
                };
                let usa_placa = c.backend.usa_placa() && principal.is_some();
                let fracao_na_placa = if !usa_placa {
                    0.0
                } else if c.backend == Backend::Proprio {
                    1.0
                } else {
                    let rec = Recursos {
                        usa_placa: true,
                        vram_livre_mb: principal.as_ref().and_then(|g| g.vram_livre_mb.or(g.vram_total_mb)),
                        ram_livre_mb: det.ram_livre_mb,
                    };
                    let p = budget::plan(&shape, &rec, s.contexto_preferido);
                    if p.todas_na_placa {
                        1.0
                    } else {
                        p.camadas_na_placa as f32 / shape.camadas.max(1) as f32
                    }
                };
                crate::escolha::Opcao {
                    variante: c.variante.clone(),
                    usa_placa,
                    forcado: s.motor_forcado.as_deref() == Some(c.variante.as_str()),
                    falhou: failed.contains(&c.variante),
                    pos_teste: pos,
                    prioridade: c.backend.prioridade(),
                    fracao_na_placa,
                }
            })
            .collect();
        let tamanho_teste =
            teste.as_ref().map(|t| t.tamanho_modelo.or_else(|| self.catalog().test_model().map(|m| m.tamanho)).unwrap_or(0));
        let (ordem, motivo) = crate::escolha::ordenar(&opcoes, model.tamanho, tamanho_teste, &self.medidas_do_modelo(&model.id));
        let mut v = base;
        v.sort_by_key(|(c, _)| ordem.iter().position(|x| *x == c.variante).unwrap_or(usize::MAX));
        (v, motivo)
    }

    pub fn force_engine(&self, variante: Option<String>) -> Result<(), MotorError> {
        if let Some(v) = &variante {
            if !self.candidates().iter().any(|c| &c.variante == v) {
                return Err(MotorError::Invalido(format!("Motor \"{v}\" não existe para esta máquina.")));
            }
        }
        {
            let mut s = self.settings.write().unwrap();
            s.motor_forcado = variante.clone();
            let _ = crate::paths::write_json(&self.paths.config_file(), &*s);
        }
        if let Some(v) = &variante {
            self.session_failed.lock().unwrap().remove(v);
        }
        self.bump();
        Ok(())
    }

    // ---------- carregar e descarregar ----------

    /// Garante que `model_id` esteja carregado, tentando os motores em ordem.
    pub async fn ensure_loaded(self: &Arc<Self>, model_id: &str) -> Result<CarregadoInfo, MotorError> {
        if self.is_paused() {
            return Err(MotorError::Pausado);
        }
        if let Some(r) = self.reserva_ativa() {
            return Err(reservada_erro(&r));
        }
        // durante o teste de velocidade a placa está ocupada: espera terminar
        let t0 = std::time::Instant::now();
        while self.bench_running.load(Ordering::SeqCst) {
            if t0.elapsed() > Duration::from_secs(240) {
                return Err(MotorError::Ocupado("O teste de velocidade ainda está rodando. Tente de novo em instantes.".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let model = self.registry.lock().unwrap().get(model_id).cloned().ok_or_else(|| MotorError::ModeloNaoEncontrado(model_id.into()))?;
        self.conferir_licenca(&model.nome, self.uso_comercial_de(&model).uso_comercial)?;
        // conversa e embeddings ficam em lugares separados: um não tira o outro da placa
        let sl = slot(model.embeddings);
        let mut guard = self.loaded[sl].lock().await;
        if self.is_paused() {
            return Err(MotorError::Pausado);
        }
        if let Some(r) = self.reserva_ativa() {
            return Err(reservada_erro(&r));
        }
        if let Some(l) = guard.as_mut() {
            // motor escolhido à mão diferente do que está rodando: troca no próximo pedido
            let forcado = self.settings().motor_forcado;
            let trocar_motor = forcado
                .as_deref()
                .is_some_and(|f| f != l.info.variante && self.engine_exe(f).is_some() && !self.session_failed.lock().unwrap().contains(f));
            let pedido_mudou = l.info.modelo_id == model_id && l.info.pedido != self.pedido_para_id(model_id);
            if l.info.modelo_id == model_id && l.server.exited().is_none() && !trocar_motor && !pedido_mudou {
                self.touch();
                return Ok(l.info.clone());
            }
            // outro modelo (ou outro motor) neste lugar: espera as conversas dele terminarem
            let t0 = std::time::Instant::now();
            while self.ativos_slot[sl].load(Ordering::SeqCst) > 0 {
                if t0.elapsed() > Duration::from_secs(120) {
                    return Err(MotorError::Ocupado("Outro modelo está respondendo agora. Tente de novo em instantes.".into()));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        if let Some(mut l) = guard.take() {
            l.server.stop().await;
            *self.snapshot[sl].write().unwrap() = None;
        }
        if !model.existe() {
            return Err(MotorError::ArquivoSumiu(model.nome));
        }
        // um carregamento por vez: o outro lugar pode estar lendo a memória livre agora
        let _carga = self.carga.lock().await;
        if let Some(r) = self.reserva_ativa() {
            return Err(reservada_erro(&r));
        }
        let inicio = std::time::Instant::now();
        let det = self.detect_now().await;
        let deteccao_s = inicio.elapsed().as_secs_f64();
        let (order, motivo) = self.engine_order_for(&model, &det);
        if order.is_empty() {
            return Err(MotorError::SemMotor);
        }
        tracing::info!(
            "carregando {}: ordem {:?} ({}), detecção {:.1}s",
            model.id,
            order.iter().map(|(c, _)| c.variante.as_str()).collect::<Vec<_>>(),
            motivo.texto(),
            deteccao_s
        );
        let mut etapas: Vec<Value> = Vec::new();
        let registrar = |me: &Self, ok: bool, variante: Option<&str>, etapas: &[Value]| {
            let total = inicio.elapsed().as_secs_f64();
            let r = json!({
                "modelo_id": model.id, "modelo": model.nome, "ok": ok, "variante": variante,
                "segundos_total": (total * 10.0).round() / 10.0,
                "segundos_deteccao": (deteccao_s * 10.0).round() / 10.0,
                "tentativas": etapas, "quando": now_unix(),
            });
            tracing::info!("carregamento de {}: {}", model.id, r);
            *me.ultimo_carregamento.write().unwrap() = Some(r);
        };
        let principal = det.principal().cloned();
        let pedido = self.pedido_para(&model);
        let shape = model.shape();
        let mut tentativas: Vec<String> = Vec::new();
        for (i, (cand, exe)) in order.iter().enumerate() {
            let mut rec = Recursos {
                usa_placa: cand.backend.usa_placa() && principal.is_some(),
                vram_livre_mb: principal.as_ref().and_then(|g| g.vram_livre_mb.or(g.vram_total_mb)),
                ram_livre_mb: det.ram_livre_mb,
            };
            // o outro lugar (conversa ou embeddings) já ocupa parte da placa
            let outro_lugar = self.snapshot[1 - sl].read().unwrap().clone();
            if let Some(outro) = outro_lugar {
                let total = principal.as_ref().and_then(|g| g.vram_total_mb);
                if let (Some(livre), Some(total)) = (rec.vram_livre_mb, total) {
                    if outro.plano.memoria_placa_mb > 0 {
                        rec.vram_livre_mb = Some(livre.min(total.saturating_sub(outro.plano.memoria_placa_mb)));
                    }
                }
                let sem_outro = rec.vram_livre_mb.map(|l| l + outro.plano.memoria_placa_mb);
                // o modelo de conversa caberia inteiro na placa sem o de embeddings, e com ele não:
                // tira o de embeddings (se estiver parado); ele volta no próximo pedido de embeddings
                if sl == SLOT_CONVERSA && rec.usa_placa && outro.embeddings && self.ativos_slot[SLOT_EMBEDDINGS].load(Ordering::SeqCst) == 0
                {
                    let com = budget::plan_com(&shape, &rec, &pedido);
                    let sem = budget::plan_com(&shape, &Recursos { vram_livre_mb: sem_outro, ..rec }, &pedido);
                    if !com.todas_na_placa && sem.todas_na_placa {
                        if let Ok(mut g) = self.loaded[SLOT_EMBEDDINGS].try_lock() {
                            if let Some(mut l) = g.take() {
                                l.server.stop().await;
                                *self.snapshot[SLOT_EMBEDDINGS].write().unwrap() = None;
                                rec.vram_livre_mb = sem_outro;
                                tracing::info!("embeddings {} descarregado para {} caber inteiro na placa", l.info.modelo_id, model.id);
                            }
                        }
                    }
                }
            }
            // o que já falhou neste motor nesta sessão não é tentado de novo
            let mut cache = if self.q8_falhou.lock().unwrap().contains(&cand.variante) { budget::CacheKv::F16 } else { pedido.cache };
            let mut atencao: Option<bool> = self.fa_falhou.lock().unwrap().contains(&cand.variante).then_some(false);
            let planejar = |cache: budget::CacheKv| {
                let mut p = budget::plan_com(&shape, &rec, &budget::PedidoContexto { contexto: pedido.contexto, cache });
                if cand.backend == Backend::Proprio {
                    // motor próprio: não sabemos se usa placa; manda tudo e deixa o motor decidir
                    p.todas_na_placa = rec.vram_livre_mb.is_some();
                }
                p
            };
            let mut plano = planejar(cache);
            let mut reduziu = false;
            loop {
                self.set_fase(Fase::Carregando, format!("Carregando {} no motor {}…", model.nome, cand.nome));
                let spec = supervisor::LaunchSpec {
                    exe: exe.clone(),
                    modelo: model.arquivo.clone(),
                    alias: model.id.clone(),
                    contexto: plano.contexto,
                    ngl: plano.ngl_arg(),
                    embeddings: model.embeddings,
                    backend: cand.backend,
                    variante: cand.variante.clone(),
                    args_extras: vec![],
                    mmproj: model.mmproj.clone().filter(|p| p.is_file()),
                    args_proprios: None,
                    cache_kv: cache,
                    atencao_rapida: atencao,
                    rota_saude: None,
                };
                let t_tentativa = std::time::Instant::now();
                let resultado = supervisor::start(&spec, &self.local, self.load_timeout).await;
                let seg = (t_tentativa.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                etapas.push(json!({
                    "variante": cand.variante, "motor": cand.nome, "segundos": seg, "ok": resultado.is_ok(),
                    "camadas_na_placa": plano.ngl_arg(), "contexto": plano.contexto, "cache_kv": cache,
                    "atencao_rapida": atencao,
                    "erro": resultado.as_ref().err().map(|e| e.to_string()),
                }));
                match resultado {
                    Ok(server) => {
                        let contexto_carregado = self.ler_contexto_real(&server.base_url).await.unwrap_or(plano.contexto);
                        // com o cache V em 8 bits o llama.cpp sempre liga a atenção rápida
                        let atencao_real = server.atencao_rapida().or((cache == budget::CacheKv::Q8_0).then_some(true)).or(atencao);
                        let info = CarregadoInfo {
                            modelo_id: model.id.clone(),
                            modelo_nome: model.nome.clone(),
                            variante: cand.variante.clone(),
                            backend: cand.backend,
                            motor_nome: cand.nome.clone(),
                            base_url: server.base_url.clone(),
                            plano: plano.clone(),
                            embeddings: model.embeddings,
                            desde: now_unix(),
                            motivo: if i == 0 { motivo.texto().to_string() } else { format!("o motor {} não funcionou", order[0].0.nome) },
                            contexto_carregado,
                            contexto_max: shape.contexto_max,
                            contexto_possivel: budget::contexto_possivel(&shape, &rec, cache),
                            cache_kv: cache,
                            atencao_rapida: atencao_real,
                            vram_livre_bytes: None,
                            memoria_cache_bytes: server.memoria_cache_mb().map(|mb| (mb * 1024.0 * 1024.0) as u64),
                            pedido,
                        };
                        registrar(self, true, Some(&cand.variante), &etapas);
                        *guard = Some(Loaded { server, info: info.clone() });
                        *self.snapshot[sl].write().unwrap() = Some(info.clone());
                        self.touch();
                        self.set_fase(Fase::Pronto, format!("{} pronto no motor {}", model.nome, cand.nome));
                        if i > 0 {
                            self.aviso("aviso", format!("O motor {} não funcionou; usando {}.", order[0].0.nome, cand.nome));
                        }
                        if let Some(a) = &plano.aviso {
                            self.aviso("info", a.clone());
                        }
                        if pedido.cache == budget::CacheKv::Q8_0 && cache != pedido.cache {
                            self.aviso(
                                "aviso",
                                format!(
                                    "O motor {} não aceitou o cache de 8 bits; usando 16 bits (contexto de {contexto_carregado} tokens).",
                                    cand.nome
                                ),
                            );
                        }
                        if atencao_real == Some(false) && !model.embeddings && self.avisou_fa.lock().unwrap().insert(cand.variante.clone())
                        {
                            self.aviso(
                                "info",
                                format!("Atenção rápida desligada: o motor {} não tem suporte para ela nesta placa.", cand.nome),
                            );
                        }
                        self.medir_memoria_livre_depois(sl, info.modelo_id.clone(), info.desde, cand.backend.usa_placa());
                        return Ok(info);
                    }
                    Err(e) => {
                        let motivo = e.to_string();
                        tracing::warn!("motor {} falhou: {motivo}; registro: {:?}", cand.variante, e.log());
                        if motivo.contains("sem memória") && !reduziu && cand.backend.usa_placa() && plano.camadas_na_placa > 1 {
                            reduziu = true;
                            plano.todas_na_placa = false;
                            plano.camadas_na_placa /= 2;
                            plano.contexto = plano.contexto.min(4096);
                            self.aviso(
                                "aviso",
                                format!("A placa ficou sem memória; tentando com menos camadas na placa ({}).", plano.camadas_na_placa),
                            );
                            continue;
                        }
                        if is_model_specific(&motivo) {
                            self.set_fase(Fase::Parado, "");
                            registrar(self, false, None, &etapas);
                            return Err(MotorError::Falhou(motivo));
                        }
                        // cache de 8 bits recusado: tenta de novo com 16 bits no mesmo motor
                        if cache == budget::CacheKv::Q8_0 {
                            self.q8_falhou.lock().unwrap().insert(cand.variante.clone());
                            cache = budget::CacheKv::F16;
                            plano = planejar(cache);
                            if reduziu {
                                // já tinha faltado memória: mantém a redução
                                plano.todas_na_placa = false;
                                plano.camadas_na_placa = (plano.camadas_na_placa / 2).max(1);
                                plano.contexto = plano.contexto.min(4096);
                            }
                            tracing::info!("motor {}: cache de 8 bits falhou; tentando com 16 bits", cand.variante);
                            continue;
                        }
                        // erro de atenção rápida: tenta sem ela
                        let fala_de_flash = e.log().iter().any(|l| l.to_lowercase().contains("flash"));
                        if atencao != Some(false) && fala_de_flash {
                            self.fa_falhou.lock().unwrap().insert(cand.variante.clone());
                            atencao = Some(false);
                            self.aviso("aviso", format!("A atenção rápida falhou no motor {}; tentando sem ela.", cand.nome));
                            continue;
                        }
                        self.mark_failed(&cand.variante);
                        tentativas.push(format!("{}: {motivo}", cand.nome));
                        if let Some((next, _)) = order.get(i + 1) {
                            self.aviso("aviso", format!("O motor {} não subiu ({motivo}) Tentando {}…", cand.nome, next.nome));
                        }
                        break;
                    }
                }
            }
        }
        self.set_fase(Fase::Parado, "");
        registrar(self, false, None, &etapas);
        Err(MotorError::Falhou(format!("Nenhum motor conseguiu abrir o modelo. {}", tentativas.join(" | "))))
    }

    /// Contexto e cache pedidos para este modelo: o do próprio modelo, senão o geral.
    pub fn pedido_para(&self, model: &InstalledModel) -> budget::PedidoContexto {
        let s = self.settings();
        if model.embeddings {
            // modelos de busca por significado: contexto curto, como sempre
            return budget::PedidoContexto { contexto: Some(s.contexto_preferido.min(8192)), cache: budget::CacheKv::F16 };
        }
        let o = self.estado.lock().unwrap().opcoes_modelo.get(&model.id).copied().unwrap_or_default();
        budget::PedidoContexto {
            contexto: o.contexto.or((!s.contexto_automatico).then_some(s.contexto_preferido)),
            cache: o.cache_kv.unwrap_or(s.cache_kv),
        }
    }

    fn pedido_para_id(&self, model_id: &str) -> budget::PedidoContexto {
        let m = self.registry.lock().unwrap().get(model_id).cloned();
        m.map(|m| self.pedido_para(&m)).unwrap_or_default()
    }

    /// Guarda o contexto e o cache pedidos para um modelo (None nos dois = volta ao geral).
    pub fn definir_opcoes_modelo(&self, model_id: &str, opcoes: OpcoesModelo) {
        {
            let mut e = self.estado.lock().unwrap();
            if opcoes == OpcoesModelo::default() {
                e.opcoes_modelo.remove(model_id);
            } else {
                e.opcoes_modelo.insert(model_id.to_string(), opcoes);
            }
        }
        self.save_estado();
    }

    pub fn opcoes_modelo(&self, model_id: &str) -> OpcoesModelo {
        self.estado.lock().unwrap().opcoes_modelo.get(model_id).copied().unwrap_or_default()
    }

    /// Contexto que o llama-server abriu de fato (`/props` → `default_generation_settings.n_ctx`).
    async fn ler_contexto_real(&self, base_url: &str) -> Option<u32> {
        let r = self.local.get(format!("{base_url}/props")).timeout(Duration::from_secs(3)).send().await.ok()?;
        let v: Value = r.json().await.ok()?;
        v.pointer("/default_generation_settings/n_ctx").and_then(|x| x.as_u64()).filter(|n| *n > 0).map(|n| n as u32)
    }

    /// Mede a memória livre depois de carregar (em segundo plano) e guarda no estado.
    fn medir_memoria_livre_depois(self: &Arc<Self>, sl: usize, modelo_id: String, desde: u64, placa: bool) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let det = me.detect_now().await;
            let mb = if placa { det.principal().and_then(|g| g.vram_livre_mb) } else { Some(det.ram_livre_mb) };
            let Some(mb) = mb else { return };
            let bytes = mb * 1024 * 1024;
            let mut g = me.loaded[sl].lock().await;
            if let Some(l) = g.as_mut().filter(|l| l.info.modelo_id == modelo_id && l.info.desde == desde) {
                l.info.vram_livre_bytes = Some(bytes);
                *me.snapshot[sl].write().unwrap() = Some(l.info.clone());
                me.bump();
            }
        });
    }

    /// Descarrega o modelo (libera a placa).
    pub async fn unload(&self) -> bool {
        let mut had = false;
        for sl in [SLOT_CONVERSA, SLOT_EMBEDDINGS] {
            had |= self.unload_slot(sl).await;
        }
        if !matches!(self.fase.read().unwrap().0, Fase::Testando | Fase::Preparando) {
            self.set_fase(Fase::Parado, "");
        }
        self.bump();
        had
    }

    /// Descarrega um dos lugares (conversa ou embeddings).
    async fn unload_slot(&self, sl: usize) -> bool {
        let mut g = self.loaded[sl].lock().await;
        let had = if let Some(mut l) = g.take() {
            l.server.stop().await;
            true
        } else {
            false
        };
        drop(g);
        *self.snapshot[sl].write().unwrap() = None;
        had
    }

    /// Descarrega um modelo específico, se estiver carregado.
    pub async fn unload_model(&self, id: &str) -> bool {
        let mut had = false;
        for sl in [SLOT_CONVERSA, SLOT_EMBEDDINGS] {
            if self.snapshot[sl].read().unwrap().as_ref().is_some_and(|i| i.modelo_id == id) {
                had |= self.unload_slot(sl).await;
            }
        }
        if self.carregados().is_empty() && !matches!(self.fase.read().unwrap().0, Fase::Testando | Fase::Preparando) {
            self.set_fase(Fase::Parado, "");
        }
        self.bump();
        had
    }

    // ---------- reserva da placa (pedido da Fornalha) ----------

    /// A reserva em vigor, se houver. Quando o tempo acaba, ela some (e avisa).
    pub fn reserva_ativa(&self) -> Option<Reserva> {
        let r = self.reserva.read().unwrap().clone()?;
        if now_unix() < r.ate {
            return Some(r);
        }
        let acabou = self.reserva.write().unwrap().take().is_some();
        if acabou {
            self.aviso("info", "A reserva da placa acabou. O Ignis volta a carregar modelos quando alguém pedir.");
            self.bump();
        }
        None
    }

    pub(crate) fn reserva_json(&self) -> Value {
        match self.reserva_ativa() {
            Some(r) => json!({"ativa": true, "mb": r.mb, "desde": r.desde, "ate": r.ate, "restante_seg": r.ate.saturating_sub(now_unix())}),
            None => json!({"ativa": false}),
        }
    }

    /// Reserva a placa por `minutos` (1 a 240): para as conversas em andamento, descarrega
    /// todos os modelos (conversa, embeddings, voz, transcrição, imagem) e recusa carregar
    /// qualquer coisa até a reserva acabar ou ser liberada. Pedir de novo troca o prazo.
    pub async fn reservar(&self, mb: Option<u64>, minutos: u64) -> Result<Value, MotorError> {
        if minutos == 0 || minutos > RESERVA_MAX_MIN {
            return Err(MotorError::Invalido(format!(
                "\"minutos\" precisa ser de 1 a {RESERVA_MAX_MIN} (ou use /motor/reservar/liberar)."
            )));
        }
        let agora = now_unix();
        let desde = self.reserva_ativa().map(|r| r.desde).unwrap_or(agora);
        *self.reserva.write().unwrap() = Some(Reserva { mb, desde, ate: agora + minutos * 60 });
        self.stop_requests(None);
        let modelos = self.carregados().len();
        self.unload().await;
        let audio = self.descarregar_audio(None).await;
        // o processo do motor some na hora, mas o driver pode levar um instante para devolver a memória
        tokio::time::sleep(Duration::from_millis(300)).await;
        let det = self.detect_now().await;
        let g = det.principal();
        let livre = g.and_then(|g| g.vram_livre_mb);
        let total = g.and_then(|g| g.vram_total_mb);
        let base = livre.or(total);
        let suficiente = match (mb, base) {
            (Some(mb), Some(l)) => Some(l >= mb),
            _ => None,
        };
        self.aviso("info", format!("Placa reservada por {minutos} min para outro programa: modelos descarregados."));
        if suficiente == Some(false) {
            self.aviso("aviso", format!("A reserva pediu {} MB, mas a placa tem {} MB livres.", mb.unwrap_or(0), base.unwrap_or(0)));
        }
        self.bump();
        Ok(json!({
            "ok": true, "reserva": self.reserva_json(),
            "descarregados": modelos + audio,
            "vram_total_mb": total, "vram_livre_mb": livre, "suficiente": suficiente,
        }))
    }

    /// Termina a reserva antes do prazo.
    pub fn liberar_reserva(&self) -> bool {
        let tinha = self.reserva.write().unwrap().take().is_some();
        if tinha {
            self.aviso("info", "Reserva da placa liberada. O Ignis volta a carregar modelos quando alguém pedir.");
            self.bump();
        }
        tinha
    }

    pub async fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.stop_requests(None);
        self.unload().await;
        self.descarregar_audio(None).await;
        self.aviso("info", "Ignis pausado: o modelo foi descarregado e novos pedidos serão recusados até você retomar.");
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.aviso("info", "Ignis retomado.");
    }

    /// Escolhe o modelo para um pedido.
    pub fn resolve_model(&self, pedido: Option<&str>, embeddings: bool) -> Result<String, MotorError> {
        let reg = self.registry.lock().unwrap();
        let pedido = pedido.map(str::trim).filter(|s| !s.is_empty() && *s != "default" && *s != "padrao");
        let m = match pedido {
            Some(p) => reg
                .get(p)
                .or_else(|| reg.modelos.iter().find(|m| m.nome.eq_ignore_ascii_case(p)))
                .or_else(|| reg.modelos.iter().find(|m| m.id.eq_ignore_ascii_case(p)))
                .ok_or_else(|| MotorError::ModeloNaoEncontrado(p.into()))?,
            None => {
                let carregado = self.loaded_info_de(embeddings).and_then(|i| reg.get(&i.modelo_id));
                let padrao = self.settings().modelo_padrao.and_then(|id| reg.get(&id).filter(|m| m.embeddings == embeddings));
                carregado.or(padrao).or_else(|| reg.modelos.iter().find(|m| m.embeddings == embeddings && m.existe())).ok_or(
                    if embeddings {
                        MotorError::Invalido(
                            "Nenhum modelo de embeddings instalado. Baixe o \"Qwen3 Embedding 0.6B\" na seção Modelos.".into(),
                        )
                    } else {
                        MotorError::SemModelo
                    },
                )?
            }
        };
        if m.embeddings != embeddings {
            return Err(MotorError::Invalido(if embeddings {
                format!("O modelo \"{}\" não gera embeddings. Use um modelo de embeddings (ex.: Qwen3 Embedding 0.6B).", m.nome)
            } else {
                format!("O modelo \"{}\" só gera embeddings; ele não conversa. Use /v1/embeddings ou escolha outro modelo.", m.nome)
            }));
        }
        Ok(m.id.clone())
    }

    pub fn begin_request(self: &Arc<Self>) -> RequestGuard {
        let id = self.next_req.fetch_add(1, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        self.requests.lock().unwrap().insert(id, cancel.clone());
        self.touch();
        RequestGuard { motor: self.clone(), id, cancel, ativo: None }
    }

    /// Para uma conversa (ou todas). Devolve quantas foram paradas.
    pub fn stop_requests(&self, id: Option<u64>) -> usize {
        let r = self.requests.lock().unwrap();
        let mut n = 0;
        for (k, c) in r.iter() {
            if id.is_none() || id == Some(*k) {
                c.cancel();
                n += 1;
            }
        }
        n
    }

    /// Guarda a velocidade da última resposta. Com `gerados` suficientes, também
    /// anota a velocidade DESTE modelo NESTE motor, que passa a pesar na escolha.
    pub fn record_speed(&self, leitura: Option<f64>, geracao: Option<f64>, gerados: Option<u64>) {
        if leitura.is_none() && geracao.is_none() {
            return;
        }
        *self.velocidade.write().unwrap() = Some(Velocidade {
            leitura_tps: leitura.map(|v| (v * 10.0).round() / 10.0),
            geracao_tps: geracao.map(|v| (v * 10.0).round() / 10.0),
            quando: now_unix(),
        });
        if let (Some(g), Some(n), Some(info), Some(det)) = (geracao, gerados, self.loaded_info_de(false), self.detection()) {
            if n >= MIN_TOKENS_MEDIDA && g > 0.0 && !info.embeddings {
                self.anotar_medida(&info.modelo_id, &det.fingerprint(), &info.variante, g, None);
            }
        }
        self.bump();
    }

    fn anotar_medida(&self, model_id: &str, fingerprint: &str, variante: &str, tps: f64, teste: Option<Vec<BenchResult>>) {
        {
            let mut e = self.estado.lock().unwrap();
            let m = e.medidas.entry(model_id.to_string()).or_default();
            if m.fingerprint != fingerprint {
                *m = MedidasModelo { fingerprint: fingerprint.to_string(), ..Default::default() };
            }
            let novo = match m.por_motor.get(variante) {
                // suaviza: uma resposta curta não muda tudo de uma vez
                Some(antigo) if teste.is_none() => 0.6 * antigo + 0.4 * tps,
                _ => tps,
            };
            m.por_motor.insert(variante.to_string(), (novo * 10.0).round() / 10.0);
            m.quando = now_unix();
            if teste.is_some() {
                m.teste = teste;
            }
        }
        self.save_estado();
    }

    /// Últimas linhas do registro do llama-server em uso.
    pub fn server_log(&self, n: usize) -> Vec<String> {
        let sl = if self.snapshot[SLOT_CONVERSA].read().unwrap().is_some() { SLOT_CONVERSA } else { SLOT_EMBEDDINGS };
        match self.loaded[sl].try_lock() {
            Ok(g) => g.as_ref().map(|l| l.server.log_tail(n)).unwrap_or_default(),
            Err(_) => vec!["(o motor está carregando um modelo agora)".into()],
        }
    }

    pub fn http_local(&self) -> &reqwest::Client {
        &self.local
    }

    // ---------- tarefas (downloads, importações) ----------

    fn task_begin(&self, id: &str, tipo: &str, nome: &str, total: Option<u64>) -> Result<CancellationToken, MotorError> {
        let mut t = self.tarefas.lock().unwrap();
        if let Some(x) = t.get(id) {
            if x.estado == "andamento" {
                return Err(MotorError::Ocupado(format!("{nome} já está em andamento.")));
            }
        }
        let cancel = CancellationToken::new();
        t.insert(
            id.to_string(),
            Tarefa {
                id: id.into(),
                tipo: tipo.into(),
                nome: nome.into(),
                baixado: 0,
                total,
                estado: "andamento".into(),
                erro: None,
                atualizado: now_unix(),
                cancel: cancel.clone(),
            },
        );
        drop(t);
        self.bump();
        Ok(cancel)
    }

    fn task_progress(&self, id: &str, p: Progress) {
        if let Some(t) = self.tarefas.lock().unwrap().get_mut(id) {
            t.baixado = p.baixado;
            if p.total.is_some() {
                t.total = p.total;
            }
            t.atualizado = now_unix();
        }
        self.bump();
    }

    fn task_finish(&self, id: &str, estado: &str, erro: Option<String>) {
        if let Some(t) = self.tarefas.lock().unwrap().get_mut(id) {
            t.estado = estado.into();
            t.erro = erro;
            t.atualizado = now_unix();
        }
        self.bump();
    }

    pub fn tarefas(&self) -> Vec<Tarefa> {
        let mut v: Vec<Tarefa> = self.tarefas.lock().unwrap().values().cloned().collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    pub fn cancel_task(&self, id: &str) -> bool {
        let t = self.tarefas.lock().unwrap();
        // aceita o id da tarefa ou o id do modelo do catálogo
        let key = if t.contains_key(id) { id.to_string() } else { format!("modelo:{id}") };
        if let Some(x) = t.get(&key) {
            x.cancel.cancel();
            return true;
        }
        false
    }

    /// Baixa um modelo do catálogo (retoma se já houver parte baixada).
    fn pastas_locais(&self) -> PastasLocais {
        let mut p = self.pastas_locais.clone().unwrap_or_else(PastasLocais::do_sistema);
        p.ignis.retain(|d| d != &self.paths.data_dir);
        p
    }

    /// O mesmo arquivo (pelo SHA-256) no Ollama, no Hugging Face ou no Ignis instalado.
    fn achar_no_computador(&self, sha: &str) -> Option<crate::locais::ModeloLocal> {
        let p = self.pastas_locais();
        crate::locais::achar_por_sha256(sha, &p.ollama, p.hugging_face.as_deref()).or_else(|| crate::locais::achar_no_ignis(sha, &p.ignis))
    }

    /// Modelos GGUF que outros programas já baixaram neste computador.
    pub fn modelos_no_computador(&self) -> Vec<crate::locais::ModeloLocal> {
        let p = self.pastas_locais();
        let mut v: Vec<crate::locais::ModeloLocal> = crate::ollama::scan_all(&p.ollama)
            .into_iter()
            .map(|o| crate::locais::ModeloLocal {
                fonte: crate::locais::Fonte::Ollama,
                tamanho: o.tamanho,
                nome: o.referencia,
                caminho: o.caminho,
            })
            .collect();
        if let Some(hf) = &p.hugging_face {
            v.extend(crate::locais::ggufs_hugging_face(hf));
        }
        v.extend(crate::locais::ggufs_ignis(&p.ignis).into_iter().map(|(m, _)| m));
        v.extend(crate::locais::ggufs_lm_studio(&p.lm_studio));
        let usados: Vec<PathBuf> = self.registry.lock().unwrap().modelos.iter().map(|m| m.arquivo.clone()).collect();
        v.retain(|m| !usados.contains(&m.caminho));
        v
    }

    /// Se o mesmo arquivo de um modelo do catálogo já foi baixado por outro
    /// programa (mesmo SHA-256), registra ele em vez de baixar de novo.
    /// Tenta um link físico na pasta do Ignis (sem gastar espaço e sem depender
    /// do outro programa); se não der (outro disco, Flatpak), lê no lugar.
    fn reaproveitar_do_computador(&self, m: &crate::catalog::CatalogModel) -> Option<String> {
        if m.mmproj.is_some() {
            // modelo com visão: o arquivo de visão vem junto no download normal
            return None;
        }
        let local = self.achar_no_computador(&m.sha256)?;
        if local.tamanho != m.tamanho {
            return None;
        }
        let dest = self.paths.models_dir().join(&m.arquivo);
        let (arquivo, origem) = if !dest.exists() && std::fs::hard_link(&local.caminho, &dest).is_ok() {
            (dest, Origem::Catalogo { id: m.id.clone() })
        } else {
            (local.caminho.clone(), Origem::NoComputador { fonte: local.fonte.nome().to_string() })
        };
        let mut im = InstalledModel::from_file(m.id.clone(), Some(m.nome.clone()), arquivo, origem, Some(m.sha256.clone())).ok()?;
        im.licenca = Some(m.licenca.clone());
        im.embeddings = im.embeddings || m.embeddings();
        self.registry.lock().unwrap().add(im).ok()?;
        self.bump();
        self.aviso("info", format!("{} já estava no computador ({}): usei de lá, sem baixar de novo.", m.nome, local.fonte.nome()));
        Some(m.id.clone())
    }

    /// Registra (lido no lugar) um GGUF que outro programa já baixou.
    fn registrar_local(&self, l: &crate::locais::ModeloLocal) -> Result<InstalledModel, MotorError> {
        // "dono/repo · arquivo.gguf" ou "pasta/arquivo.gguf": o nome do arquivo identifica o modelo
        let arquivo = l.nome.rsplit(['·', '/']).next().unwrap_or(&l.nome).trim();
        let stem = arquivo.trim_end_matches(".gguf");
        let id = format!("local/{}", crate::util::safe_file_name(stem));
        let im = InstalledModel::from_file(
            id,
            Some(stem.to_string()),
            l.caminho.clone(),
            Origem::NoComputador { fonte: l.fonte.nome().into() },
            None,
        )
        .map_err(|e| MotorError::Falhou(e.to_string()))?;
        self.registry.lock().unwrap().add(im.clone()).map_err(|e| MotorError::Falhou(e.to_string()))?;
        self.bump();
        Ok(im)
    }

    /// Registra um GGUF pequeno que já está no computador para o teste de velocidade.
    fn usar_modelo_pequeno_do_computador(self: &Arc<Self>) -> Option<String> {
        let mut locais: Vec<crate::locais::ModeloLocal> =
            self.modelos_no_computador().into_iter().filter(|m| m.tamanho >= 50_000_000 && m.tamanho <= TAMANHO_MAX_TESTE).collect();
        locais.sort_by_key(|m| m.tamanho);
        for l in locais {
            // modelos de embeddings não servem para o teste
            if crate::gguf::ModelInfo::read(&l.caminho).map(|i| i.embeddings).unwrap_or(true) {
                continue;
            }
            if let Ok(im) = self.registrar_local(&l) {
                self.aviso(
                    "info",
                    format!("Para o teste, usei {} que já estava no computador ({}), sem baixar nada.", l.nome, l.fonte.nome()),
                );
                return Some(im.id);
            }
        }
        None
    }

    pub fn start_model_download(self: &Arc<Self>, catalog_id: &str) -> Result<String, MotorError> {
        let m = self
            .catalog()
            .get(catalog_id)
            .cloned()
            .ok_or_else(|| MotorError::Invalido(format!("\"{catalog_id}\" não está no catálogo.")))?;
        if self.registry.lock().unwrap().get(&m.id).map(|x| x.existe()).unwrap_or(false) {
            return Err(MotorError::Invalido(format!("{} já está instalado.", m.nome)));
        }
        if let Some(id) = self.reaproveitar_do_computador(&m) {
            return Ok(id);
        }
        let tid = format!("modelo:{}", m.id);
        let cancel = self.task_begin(&tid, "modelo", &m.nome, Some(m.tamanho_total()))?;
        let me = self.clone();
        let tid2 = tid.clone();
        tokio::spawn(async move {
            let r = me.download_catalog_model(&m, &tid2, &cancel).await;
            match r {
                Ok(()) => {
                    me.task_finish(&tid2, "concluida", None);
                    me.aviso("info", format!("{} baixado e pronto para usar.", m.nome));
                }
                Err(DownloadError::Cancelled) => me.task_finish(&tid2, "pausada", None),
                Err(e) => {
                    me.task_finish(&tid2, "erro", Some(e.to_string()));
                    me.aviso("erro", format!("Download de {} falhou: {e}", m.nome));
                }
            }
        });
        Ok(tid)
    }

    async fn download_catalog_model(
        &self,
        m: &crate::catalog::CatalogModel,
        tid: &str,
        cancel: &CancellationToken,
    ) -> Result<(), DownloadError> {
        let dest = self.paths.models_dir().join(&m.arquivo);
        let total = m.tamanho_total();
        let cb = |p: Progress| self.task_progress(tid, Progress { baixado: p.baixado, total: Some(total) });
        let token = self.hf_token();
        download::download_file(&self.http, &m.download_url(), &dest, Some(&m.sha256), Some(m.tamanho), cancel, &cb, token.as_deref())
            .await?;
        // arquivo de visão (mmproj), no mesmo repositório e revisão
        let mmproj = match (&m.mmproj, m.mmproj_url()) {
            (Some(x), Some(url)) => {
                let destino = self.paths.models_dir().join(&x.arquivo);
                let base = m.tamanho;
                let cb2 = |p: Progress| self.task_progress(tid, Progress { baixado: base + p.baixado, total: Some(total) });
                download::download_file(&self.http, &url, &destino, Some(&x.sha256), Some(x.tamanho), cancel, &cb2, token.as_deref())
                    .await?;
                Some(destino)
            }
            _ => None,
        };
        let mut im = InstalledModel::from_file(
            m.id.clone(),
            Some(m.nome.clone()),
            dest,
            Origem::Catalogo { id: m.id.clone() },
            Some(m.sha256.clone()),
        )
        .map_err(|e| DownloadError::Io(std::io::Error::other(e.to_string())))?;
        im.licenca = Some(m.licenca.clone());
        im.embeddings = im.embeddings || m.embeddings();
        im.mmproj = mmproj;
        self.registry.lock().unwrap().add(im)?;
        self.bump();
        Ok(())
    }

    /// Remove um modelo (ou um download incompleto do catálogo).
    pub async fn remove_model(&self, id: &str) -> Result<String, MotorError> {
        self.unload_model(id).await;
        let r = self.registry.lock().unwrap().remove(id, &self.paths.models_dir()).map_err(|e| MotorError::Falhou(e.to_string()))?;
        let msg = match r {
            Some(RemoveOutcome::Apagado) => "Modelo apagado do disco.".to_string(),
            Some(RemoveOutcome::SoDaLista) => "Modelo tirado da lista (o arquivo original foi mantido).".to_string(),
            None if id.starts_with("hf:") => {
                // download incompleto de um repositório do Hugging Face
                self.cancel_task(id);
                let resto = &id[3..];
                let mut it = resto.splitn(3, '/');
                let (Some(dono), Some(nome), Some(arquivo)) = (it.next(), it.next(), it.next()) else {
                    return Err(MotorError::ModeloNaoEncontrado(id.into()));
                };
                let pasta = self.paths.models_dir().join("hf").join(format!("{dono}__{nome}"));
                let base = arquivo.rsplit('/').next().unwrap_or(arquivo).trim_end_matches(".gguf").to_string();
                let prefixo = crate::util::safe_file_name(&base);
                let prefixo = prefixo.split("-00001-of-").next().unwrap_or(&prefixo).to_string();
                if let Ok(rd) = std::fs::read_dir(&pasta) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if n.starts_with(&prefixo) && n.ends_with(".part") {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
                self.tarefas.lock().unwrap().remove(id);
                "Download incompleto apagado.".to_string()
            }
            None => {
                // download incompleto do catálogo?
                let cat = self.catalog();
                let Some(m) = cat.get(id) else { return Err(MotorError::ModeloNaoEncontrado(id.into())) };
                self.cancel_task(&format!("modelo:{id}"));
                download::remove_partial(&self.paths.models_dir().join(&m.arquivo));
                self.tarefas.lock().unwrap().remove(&format!("modelo:{id}"));
                "Download incompleto apagado.".to_string()
            }
        };
        if self.settings().modelo_padrao.as_deref() == Some(id) {
            let mut s = self.settings.write().unwrap();
            s.modelo_padrao = None;
            let _ = crate::paths::write_json(&self.paths.config_file(), &*s);
        }
        self.bump();
        Ok(msg)
    }

    // ---------- Hugging Face: qualquer modelo ----------

    pub fn hf_token(&self) -> Option<String> {
        self.hf_token.read().unwrap().clone()
    }

    pub fn hf_conta(&self) -> Value {
        json!({
            "configurado": self.hf_token().is_some(),
            "nome": *self.hf_nome.read().unwrap(),
            "somente_memoria": self.embutido,
        })
    }

    /// Salva (ou remove, com texto vazio) o token da pessoa, conferindo antes.
    pub async fn set_hf_token(&self, token: &str) -> Result<Value, MotorError> {
        let t = token.trim();
        if t.is_empty() {
            if !self.embutido {
                crate::hub::save_token(&self.paths.config_dir, None).map_err(|e| MotorError::Falhou(e.to_string()))?;
            }
            *self.hf_token.write().unwrap() = None;
            *self.hf_nome.write().unwrap() = None;
            self.bump();
            return Ok(self.hf_conta());
        }
        let nome = crate::hub::whoami(&self.http, t).await.map_err(|e| MotorError::Invalido(e.to_string()))?;
        if !self.embutido {
            crate::hub::save_token(&self.paths.config_dir, Some(t)).map_err(|e| MotorError::Falhou(e.to_string()))?;
        }
        *self.hf_token.write().unwrap() = Some(t.to_string());
        *self.hf_nome.write().unwrap() = Some(nome.clone());
        self.aviso("info", format!("Conta do Hugging Face conectada ({nome})."));
        Ok(self.hf_conta())
    }

    /// O aplicativo hospedeiro já validou este token e o recuperou do próprio cofre.
    pub fn restore_hf_token(&self, token: &str) -> Result<Value, MotorError> {
        let token = token.trim();
        if !self.embutido || self.token.is_none() || token.is_empty() {
            return Err(MotorError::Invalido("Restauração exige o Ignis embutido com autenticação.".into()));
        }
        *self.hf_token.write().unwrap() = Some(token.to_string());
        *self.hf_nome.write().unwrap() = None;
        self.bump();
        Ok(self.hf_conta())
    }

    fn hub_err(e: crate::hub::HubError) -> MotorError {
        match e {
            crate::hub::HubError::NaoEncontrado => MotorError::ModeloNaoEncontrado("(Hugging Face)".into()),
            crate::hub::HubError::PedeAceite { .. } | crate::hub::HubError::TokenRecusado => MotorError::Invalido(e.to_string()),
            other => MotorError::Falhou(other.to_string()),
        }
    }

    pub async fn hub_search(&self, q: &str) -> Result<Vec<crate::hub::HubModel>, MotorError> {
        if q.trim().len() < 2 {
            return Err(MotorError::Invalido("Escreva pelo menos 2 letras para buscar.".into()));
        }
        crate::hub::search(&self.http, self.hf_token().as_deref(), q, 30).await.map_err(Self::hub_err)
    }

    pub async fn hub_repo(&self, repo: &str) -> Result<crate::hub::HubRepo, MotorError> {
        crate::hub::files(&self.http, self.hf_token().as_deref(), repo).await.map_err(Self::hub_err)
    }

    /// Lê o cabeçalho do arquivo no Hugging Face e diz se cabe na placa.
    pub async fn hub_info(&self, repo: &str, revisao: &str, arquivo: &str, rec: &Recursos) -> Result<Value, MotorError> {
        let info = crate::hub::header_info(&self.http, self.hf_token().as_deref(), repo, revisao, arquivo).await.map_err(Self::hub_err)?;
        let r = self.hub_repo(repo).await?;
        let f = r.arquivos.iter().find(|f| f.partes.first().map(|p| p.nome.as_str()) == Some(arquivo) || f.nome == arquivo);
        let tamanho = f.map(|f| f.tamanho).unwrap_or(0);
        let shape = budget::ModelShape {
            tamanho_arquivo: tamanho,
            camadas: info.camadas,
            kv_bytes_por_token: info.kv_bytes_por_token(),
            contexto_max: info.contexto_treino,
            embd: info.embd,
        };
        let plano = budget::plan(&shape, rec, self.settings().contexto_preferido);
        Ok(json!({"info": info, "plano": plano, "rotulo": plano.encaixe.rotulo()}))
    }

    /// Baixa um modelo (todas as partes) de qualquer repositório, com o mmproj se pedido.
    pub fn start_hub_download(self: &Arc<Self>, repo: String, arquivo: String, com_mmproj: Option<String>) -> Result<String, MotorError> {
        if !crate::hub::valid_repo(&repo) {
            return Err(MotorError::Invalido("Repositório inválido.".into()));
        }
        let tid = format!("hf:{repo}/{arquivo}");
        let nome_curto = arquivo.rsplit('/').next().unwrap_or(&arquivo).trim_end_matches(".gguf").to_string();
        let cancel = self.task_begin(&tid, "modelo", &nome_curto, None)?;
        let tid_out = tid.clone();
        let me = self.clone();
        tokio::spawn(async move {
            let r = me.hub_download_inner(&repo, &arquivo, com_mmproj.as_deref(), &tid, &cancel).await;
            match r {
                Ok(nome) => {
                    me.task_finish(&tid, "concluida", None);
                    me.aviso("info", format!("{nome} baixado e pronto para usar."));
                }
                Err(MotorError::Ocupado(_)) => me.task_finish(&tid, "pausada", None),
                Err(e) => {
                    me.task_finish(&tid, "erro", Some(e.to_string()));
                    me.aviso("erro", format!("Download de {nome_curto} falhou: {e}"));
                }
            }
        });
        Ok(tid_out)
    }

    async fn hub_download_inner(
        &self,
        repo: &str,
        arquivo: &str,
        com_mmproj: Option<&str>,
        tid: &str,
        cancel: &CancellationToken,
    ) -> Result<String, MotorError> {
        let r = self.hub_repo(repo).await?;
        let f = r
            .arquivos
            .iter()
            .find(|f| f.nome == arquivo || f.partes.first().map(|p| p.nome.as_str()) == Some(arquivo))
            .cloned()
            .ok_or_else(|| MotorError::Invalido(format!("O arquivo {arquivo} não está mais no repositório.")))?;
        let mm = com_mmproj.and_then(|n| r.mmproj.iter().find(|p| p.nome == n).cloned());
        let pasta = self.paths.models_dir().join("hf").join(repo.replace('/', "__"));
        let total: u64 = f.tamanho + mm.as_ref().map(|p| p.tamanho).unwrap_or(0);
        let token = self.hf_token();
        let mut feito = 0u64;
        let mut locais: Vec<PathBuf> = Vec::new();
        for parte in f.partes.iter().chain(mm.iter()) {
            let base = parte.nome.rsplit('/').next().unwrap_or(&parte.nome).to_string();
            let dest = pasta.join(crate::util::safe_file_name(&base));
            let antes = feito;
            let cb = |p: Progress| self.task_progress(tid, Progress { baixado: antes + p.baixado, total: Some(total) });
            let url = crate::hub::file_url(repo, &r.revisao, &parte.nome);
            if !dest.exists() {
                match download::download_file(
                    &self.http,
                    &url,
                    &dest,
                    parte.sha256.as_deref(),
                    Some(parte.tamanho),
                    cancel,
                    &cb,
                    token.as_deref(),
                )
                .await
                {
                    Ok(()) => {}
                    Err(DownloadError::Cancelled) => return Err(MotorError::Ocupado("cancelado".into())),
                    Err(DownloadError::Http(401 | 403)) => {
                        return Err(MotorError::Invalido(crate::hub::HubError::PedeAceite { repo: repo.into() }.to_string()))
                    }
                    Err(e) => return Err(MotorError::Falhou(e.to_string())),
                }
            }
            feito += parte.tamanho;
            locais.push(dest);
        }
        let mmproj_local = if mm.is_some() { locais.pop() } else { None };
        let principal = locais.first().cloned().ok_or_else(|| MotorError::Falhou("nada baixado".into()))?;
        let stem = f.nome.rsplit('/').next().unwrap_or(&f.nome).trim_end_matches(".gguf").to_string();
        let id = format!("hf/{repo}/{stem}");
        let nome = match &f.quantizacao {
            Some(q) => format!("{} ({q})", repo.rsplit('/').next().unwrap_or(repo).trim_end_matches("-GGUF").trim_end_matches("-gguf")),
            None => stem.clone(),
        };
        let mut im = InstalledModel::from_file(
            id,
            Some(nome.clone()),
            principal,
            Origem::HuggingFace { repo: repo.into(), arquivo: f.nome.clone(), revisao: r.revisao.clone() },
            f.partes.first().and_then(|p| p.sha256.clone()),
        )
        .map_err(|e| MotorError::Falhou(e.to_string()))?;
        im.partes = locais.into_iter().skip(1).collect();
        im.mmproj = mmproj_local;
        im.tamanho = total;
        im.licenca = r.licenca.clone();
        self.registry.lock().unwrap().add(im).map_err(|e| MotorError::Falhou(e.to_string()))?;
        self.bump();
        Ok(nome)
    }

    // ---------- Ollama e arquivos locais ----------

    pub fn ollama_scan(&self) -> Vec<Value> {
        let reg = self.registry.lock().unwrap();
        ollama::scan_all(&[])
            .into_iter()
            .map(|m| {
                let id = ollama::model_id(&m.referencia);
                let ja = reg.get(&id).is_some();
                json!({
                    "referencia": m.referencia,
                    "id": id,
                    "caminho": m.caminho,
                    "tamanho": m.tamanho,
                    "pasta": m.pasta_ollama,
                    "ja_importado": ja,
                })
            })
            .collect()
    }

    /// Importa um modelo do Ollama: "usar" (lê no lugar) ou "copiar".
    pub fn import_ollama(self: &Arc<Self>, referencia: &str, modo: &str, pastas_extras: &[PathBuf]) -> Result<String, MotorError> {
        let m = ollama::scan_all(pastas_extras)
            .into_iter()
            .find(|m| m.referencia == referencia)
            .ok_or_else(|| MotorError::Invalido(format!("Não achei \"{referencia}\" na pasta do Ollama.")))?;
        let id = ollama::model_id(&m.referencia);
        match modo {
            "usar" => {
                let im = InstalledModel::from_file(
                    id.clone(),
                    Some(m.referencia.clone()),
                    m.caminho.clone(),
                    Origem::OllamaReferencia { referencia: m.referencia.clone() },
                    Some(m.sha256.clone()),
                )
                .map_err(|e| MotorError::Falhou(e.to_string()))?;
                self.registry.lock().unwrap().add(im).map_err(|e| MotorError::Falhou(e.to_string()))?;
                self.aviso("info", format!("{} importado do Ollama (lido direto da pasta do Ollama).", m.referencia));
                Ok(id)
            }
            "copiar" => {
                let tid = format!("importacao:{}", m.referencia);
                let cancel = self.task_begin(&tid, "importacao", &m.referencia, Some(m.tamanho))?;
                let me = self.clone();
                let dest =
                    self.paths.models_dir().join(format!("{}.gguf", crate::util::safe_file_name(&format!("ollama-{}", m.referencia))));
                tokio::spawn(async move {
                    let me2 = me.clone();
                    let tid2 = tid.clone();
                    let src = m.caminho.clone();
                    let sha = m.sha256.clone();
                    let d2 = dest.clone();
                    let c2 = cancel.clone();
                    let total = m.tamanho;
                    let r = tokio::task::spawn_blocking(move || {
                        ollama::copy_verified(&src, &d2, &sha, &|| c2.is_cancelled(), &|n| {
                            me2.task_progress(&tid2, Progress { baixado: n, total: Some(total) })
                        })
                    })
                    .await;
                    match r {
                        Ok(Ok(true)) => {
                            match InstalledModel::from_file(
                                id.clone(),
                                Some(m.referencia.clone()),
                                dest,
                                Origem::OllamaCopia { referencia: m.referencia.clone() },
                                Some(m.sha256.clone()),
                            ) {
                                Ok(im) => {
                                    let _ = me.registry.lock().unwrap().add(im);
                                    me.task_finish(&tid, "concluida", None);
                                    me.aviso("info", format!("{} copiado do Ollama.", m.referencia));
                                }
                                Err(e) => me.task_finish(&tid, "erro", Some(e.to_string())),
                            }
                        }
                        Ok(Ok(false)) => me.task_finish(
                            &tid,
                            "erro",
                            Some("A cópia não conferiu com o original (SHA-256). Nada foi alterado no Ollama.".into()),
                        ),
                        Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => me.task_finish(&tid, "pausada", None),
                        Ok(Err(e)) => me.task_finish(&tid, "erro", Some(e.to_string())),
                        Err(e) => me.task_finish(&tid, "erro", Some(e.to_string())),
                    }
                });
                Ok(ollama::model_id(referencia))
            }
            _ => Err(MotorError::Invalido("modo precisa ser \"usar\" ou \"copiar\".".into())),
        }
    }

    /// Adiciona um arquivo GGUF qualquer (lido no lugar, nunca apagado).
    pub fn import_file(&self, caminho: &Path) -> Result<String, MotorError> {
        if !crate::gguf::is_gguf(caminho) {
            return Err(MotorError::Invalido("Este arquivo não é um modelo GGUF.".into()));
        }
        // arquivo de outro programa (o Hugging Face guarda pelo hash): usa o nome de verdade
        if let Some(l) = self.modelos_no_computador().into_iter().find(|l| l.caminho == caminho) {
            if l.fonte != crate::locais::Fonte::Ollama {
                return self.registrar_local(&l).map(|im| im.id);
            }
        }
        let stem = caminho.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "modelo".into());
        let id = format!("arquivo/{}", crate::util::safe_file_name(&stem));
        let im = InstalledModel::from_file(id.clone(), Some(stem), caminho.to_path_buf(), Origem::Arquivo, None)
            .map_err(|e| MotorError::Falhou(e.to_string()))?;
        self.registry.lock().unwrap().add(im).map_err(|e| MotorError::Falhou(e.to_string()))?;
        self.bump();
        Ok(id)
    }

    // ---------- preparação e teste de velocidade ----------

    fn bench_model(&self) -> Option<InstalledModel> {
        let reg = self.registry.lock().unwrap();
        let cat = self.catalog();
        let teste = cat.test_model().map(|m| m.id.clone());
        reg.modelos
            .iter()
            .filter(|m| !m.embeddings && m.existe() && m.tamanho <= TAMANHO_MAX_TESTE)
            .min_by_key(|m| (Some(&m.id) != teste.as_ref(), m.tamanho))
            .cloned()
    }

    /// O que falta baixar para preparar esta máquina.
    pub fn preparation_plan(&self) -> Value {
        let m = self.manifest();
        let mut total = 0u64;
        let motores: Vec<Value> = self
            .candidates()
            .into_iter()
            .filter(|c| c.disponivel && c.variante != VARIANTE_PROPRIA)
            .map(|c| {
                let instalado = self.engine_exe(&c.variante).is_some();
                let falta = if instalado {
                    0
                } else {
                    c.tamanho_download.saturating_sub(m.variant(&c.variante).map(|v| self.store.partial_bytes(v)).unwrap_or(0))
                };
                total += falta;
                json!({"variante": c.variante, "nome": c.nome, "tamanho": c.tamanho_download, "instalado": instalado})
            })
            .collect();
        let modelo_teste = if self.bench_model().is_some() {
            Value::Null
        } else {
            let cat = self.catalog();
            match cat.test_model() {
                Some(t) => match self.achar_no_computador(&t.sha256) {
                    Some(l) => json!({"id": t.id, "nome": t.nome, "tamanho": t.tamanho, "ja_no_computador": l.fonte.nome()}),
                    None => match self
                        .modelos_no_computador()
                        .into_iter()
                        .filter(|m| m.tamanho >= 50_000_000 && m.tamanho <= TAMANHO_MAX_TESTE)
                        .min_by_key(|m| m.tamanho)
                    {
                        Some(l) => json!({"id": null, "nome": l.nome, "tamanho": l.tamanho, "ja_no_computador": l.fonte.nome()}),
                        None => {
                            total += t.tamanho;
                            json!({"id": t.id, "nome": t.nome, "tamanho": t.tamanho})
                        }
                    },
                },
                None => Value::Null,
            }
        };
        json!({"motores": motores, "modelo_teste": modelo_teste, "total": total})
    }

    pub fn needs_preparation(&self) -> bool {
        let Some(det) = self.detection() else { return false };
        let algum_motor = self.candidates().iter().any(|c| c.disponivel && self.engine_exe(&c.variante).is_some());
        !algum_motor || !self.bench_is_current(&det)
    }

    /// Baixa os motores da placa + modelo de teste e roda o teste de velocidade.
    pub fn prepare(self: &Arc<Self>) -> Result<(), MotorError> {
        if matches!(self.fase.read().unwrap().0, Fase::Preparando | Fase::Testando) {
            return Err(MotorError::Ocupado("A preparação já está em andamento.".into()));
        }
        self.set_fase(Fase::Preparando, "Preparando o Ignis para a sua placa…");
        let me = self.clone();
        tokio::spawn(async move {
            if me.detection().is_none() {
                me.detect_now().await;
            }
            let m = me.manifest();
            for c in me.candidates().into_iter().filter(|c| c.disponivel && c.variante != VARIANTE_PROPRIA) {
                if me.engine_exe(&c.variante).is_some() {
                    continue;
                }
                let Some(v) = m.variant(&c.variante).cloned() else { continue };
                let tid = format!("motor:{}", v.id);
                let Ok(cancel) = me.task_begin(&tid, "motor", &format!("Motor {}", c.nome), Some(v.tamanho_total())) else { continue };
                me.set_fase(Fase::Preparando, format!("Baixando o motor {}…", c.nome));
                let cb = |p: Progress| me.task_progress(&tid, p);
                match me.store.install(&me.http, &m, &v, &cancel, &cb).await {
                    Ok(_) => me.task_finish(&tid, "concluida", None),
                    Err(crate::engine::install::InstallError::Download(DownloadError::Cancelled)) => {
                        me.task_finish(&tid, "pausada", None);
                        me.set_fase(Fase::Parado, "");
                        me.aviso("info", "Preparação pausada. Clique em Preparar para continuar de onde parou.");
                        return;
                    }
                    Err(e) => {
                        me.task_finish(&tid, "erro", Some(e.to_string()));
                        me.aviso("erro", format!("Não consegui instalar o motor {}: {e}", c.nome));
                    }
                }
            }
            if me.bench_model().is_none() {
                // antes de baixar: o mesmo arquivo, ou outro modelo pequeno, já pode estar no computador
                let cat = me.catalog();
                if let Some(t) = cat.test_model().cloned() {
                    if me.reaproveitar_do_computador(&t).is_none() {
                        me.usar_modelo_pequeno_do_computador();
                    }
                }
            }
            if me.bench_model().is_none() {
                let cat = me.catalog();
                if let Some(t) = cat.test_model().cloned() {
                    me.set_fase(Fase::Preparando, format!("Baixando o modelo de teste ({})…", t.nome));
                    let tid = format!("modelo:{}", t.id);
                    if let Ok(cancel) = me.task_begin(&tid, "modelo", &t.nome, Some(t.tamanho)) {
                        match me.download_catalog_model(&t, &tid, &cancel).await {
                            Ok(()) => me.task_finish(&tid, "concluida", None),
                            Err(DownloadError::Cancelled) => {
                                me.task_finish(&tid, "pausada", None);
                                me.set_fase(Fase::Parado, "");
                                return;
                            }
                            Err(e) => {
                                me.task_finish(&tid, "erro", Some(e.to_string()));
                                me.aviso("erro", format!("Não consegui baixar o modelo de teste: {e}"));
                            }
                        }
                    }
                }
            }
            me.set_fase(Fase::Parado, "");
            me.benchmark_inner().await;
        });
        Ok(())
    }

    /// Roda o teste de velocidade em segundo plano.
    pub fn run_benchmark(self: &Arc<Self>) {
        if self.bench_running.load(Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move { me.benchmark_inner().await });
    }

    /// Mede todos os motores com um modelo instalado (do jeito que ele seria
    /// carregado: camadas na placa e contexto do orçamento). O resultado passa a
    /// decidir o motor desse modelo.
    pub fn run_benchmark_model(self: &Arc<Self>, model_id: &str) -> Result<(), MotorError> {
        let model = self.registry.lock().unwrap().get(model_id).cloned().ok_or_else(|| MotorError::ModeloNaoEncontrado(model_id.into()))?;
        if model.embeddings {
            return Err(MotorError::Invalido(
                "Modelos de embeddings não escrevem texto; o teste de velocidade é para modelos de conversa.".into(),
            ));
        }
        if !model.existe() {
            return Err(MotorError::ArquivoSumiu(model.nome));
        }
        if self.bench_running.load(Ordering::SeqCst) {
            return Err(MotorError::Ocupado("Já tem um teste de velocidade rodando.".into()));
        }
        let me = self.clone();
        tokio::spawn(async move { me.benchmark_model_inner(model).await });
        Ok(())
    }

    async fn benchmark_model_inner(self: &Arc<Self>, model: InstalledModel) {
        if self.bench_running.swap(true, Ordering::SeqCst) {
            return;
        }
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _release = Release(&self.bench_running);
        while self.ativos() > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.unload().await;
        let det = self.detect_now().await;
        let principal = det.principal().cloned();
        let ctx = self.settings().contexto_preferido.min(4096);
        let cands: Vec<(Candidate, PathBuf)> =
            self.candidates().into_iter().filter(|c| c.disponivel).filter_map(|c| self.engine_exe(&c.variante).map(|e| (c, e))).collect();
        if cands.is_empty() {
            self.aviso("erro", "Nenhum motor instalado para testar. Clique em Preparar.");
            return;
        }
        let n = cands.len();
        let mut resultados = Vec::new();
        for (i, (c, exe)) in cands.iter().enumerate() {
            self.set_fase(Fase::Testando, format!("Testando {} no motor {} ({} de {n})…", model.nome, c.nome, i + 1));
            let rec = Recursos {
                usa_placa: c.backend.usa_placa() && principal.is_some(),
                vram_livre_mb: principal.as_ref().and_then(|g| g.vram_livre_mb.or(g.vram_total_mb)),
                ram_livre_mb: det.ram_livre_mb,
            };
            let plano = budget::plan(&model.shape(), &rec, ctx);
            let r = benchmark::bench_one_com(
                exe,
                &c.variante,
                c.backend,
                &model.arquivo,
                &self.local,
                &plano.ngl_arg(),
                plano.contexto.max(1024),
                Duration::from_secs(300),
            )
            .await;
            resultados.push(r);
        }
        let fp = det.fingerprint();
        {
            let mut e = self.estado.lock().unwrap();
            let por_motor: HashMap<String, f64> =
                resultados.iter().filter(|r| r.ok).filter_map(|r| r.geracao_tps.map(|g| (r.variante.clone(), g))).collect();
            e.medidas.insert(
                model.id.clone(),
                MedidasModelo { fingerprint: fp, por_motor, quando: now_unix(), teste: Some(resultados.clone()) },
            );
        }
        self.save_estado();
        self.set_fase(Fase::Parado, "");
        let ordem = benchmark::rank(&resultados);
        match ordem.first().and_then(|v| resultados.iter().find(|r| &r.variante == v)) {
            Some(best) => self.aviso(
                "info",
                format!(
                    "Teste com {}: o motor {} foi o mais rápido ({} tokens/s). O Ignis vai usar ele para este modelo.",
                    model.nome,
                    best.nome,
                    format!("{:.1}", best.geracao_tps.unwrap_or(0.0)).replace('.', ",")
                ),
            ),
            None => self.aviso("erro", format!("Nenhum motor conseguiu rodar {} no teste.", model.nome)),
        }
    }

    async fn benchmark_inner(self: &Arc<Self>) {
        if self.bench_running.swap(true, Ordering::SeqCst) {
            return;
        }
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _release = Release(&self.bench_running);
        if self.ativos() > 0 {
            self.aviso("info", "O teste de velocidade espera as conversas em andamento terminarem…");
            while self.ativos() > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        self.unload().await;
        let Some(modelo) = self.bench_model() else {
            self.aviso("erro", "Não há modelo pequeno para o teste. Clique em Preparar para baixar o modelo de teste.");
            return;
        };
        let det = match self.detection() {
            Some(d) => d,
            None => self.detect_now().await,
        };
        let cands: Vec<(Candidate, PathBuf)> =
            self.candidates().into_iter().filter(|c| c.disponivel).filter_map(|c| self.engine_exe(&c.variante).map(|e| (c, e))).collect();
        if cands.is_empty() {
            self.aviso("erro", "Nenhum motor instalado para testar. Clique em Preparar.");
            return;
        }
        let n = cands.len();
        let mut resultados = Vec::new();
        for (i, (c, exe)) in cands.iter().enumerate() {
            self.set_fase(Fase::Testando, format!("Testando o motor {} ({} de {n})…", c.nome, i + 1));
            let r = benchmark::bench_one(exe, &c.variante, c.backend, &modelo.arquivo, &self.local).await;
            resultados.push(r);
        }
        let ordem = benchmark::rank(&resultados);
        {
            let mut sf = self.session_failed.lock().unwrap();
            for v in &ordem {
                sf.remove(v);
            }
        }
        let teste = TesteSalvo {
            fingerprint: det.fingerprint(),
            llama_cpp: self.manifest().llama_cpp.versao,
            quando: now_unix(),
            resultados: resultados.clone(),
            ordem: ordem.clone(),
            tamanho_modelo: Some(modelo.tamanho),
            modelo_nome: Some(modelo.nome.clone()),
        };
        self.estado.lock().unwrap().teste = Some(teste);
        self.save_estado();
        self.set_fase(Fase::Parado, "");
        match ordem.first().and_then(|v| resultados.iter().find(|r| &r.variante == v)) {
            Some(best) => self.aviso(
                "info",
                format!(
                    "Teste concluído: o motor {} foi o mais rápido ({} tokens/s escrevendo).",
                    best.nome,
                    format!("{:.1}", best.geracao_tps.unwrap_or(0.0)).replace('.', ",")
                ),
            ),
            None => self.aviso("erro", "Nenhum motor funcionou no teste. Veja os detalhes na seção Placa."),
        }
    }

    pub fn bench_running(&self) -> bool {
        self.bench_running.load(Ordering::SeqCst)
    }

    pub fn bench(&self) -> Option<TesteSalvo> {
        self.estado.lock().unwrap().teste.clone()
    }

    // ---------- configurações ----------

    pub fn update_settings(&self, patch: SettingsPatch) -> Result<Settings, MotorError> {
        let old = self.settings();
        let mut new = old.clone();
        patch.apply(&mut new);
        if self.embutido {
            // quem hospeda cuida disso
            new.abrir_com_computador = false;
            new.procurar_atualizacoes = false;
        }
        if let Some(p) = &new.llama_server_proprio {
            if !p.is_file() {
                return Err(MotorError::Invalido(format!("Não achei o arquivo {}.", p.display())));
            }
        }
        crate::paths::write_json(&self.paths.config_file(), &new).map_err(|e| MotorError::Falhou(e.to_string()))?;
        *self.settings.write().unwrap() = new.clone();
        if new.abrir_com_computador != old.abrir_com_computador {
            if let Err(e) = autostart::set(new.abrir_com_computador, self.launcher.as_ref()) {
                self.aviso("erro", format!("Não consegui mudar o \"abrir com o computador\": {e}"));
            }
        }
        if new.porta != old.porta {
            let _ = self.porta_tx.send(new.porta);
        }
        self.bump();
        Ok(new)
    }

    // ---------- atualizações ----------

    pub async fn check_updates(&self) -> Result<UpdateCheck, MotorError> {
        let url = std::env::var("IGNIS_URL_ATUALIZACOES").unwrap_or_else(|_| URL_ATUALIZACOES.to_string());
        let remoto = updates::fetch(&self.http, &url).await.map_err(MotorError::Falhou)?;
        let r = updates::compare(remoto, APP_VERSION, &self.manifest(), &self.catalog()).map_err(MotorError::Falhou)?;
        self.estado.lock().unwrap().ultima_verificacao = now_unix();
        self.save_estado();
        if r.tem_algo() {
            let mut partes = Vec::new();
            if let Some(a) = &r.app {
                partes.push(format!("aplicativo {}", a.versao));
            }
            if let Some(m) = &r.motor {
                partes.push(format!("motor llama.cpp {m}"));
            }
            if r.catalogo.is_some() {
                partes.push("catálogo de modelos".into());
            }
            self.aviso("info", format!("Atualização disponível: {}. Veja em Motor → Atualizações.", partes.join(", ")));
        }
        *self.update_info.write().unwrap() = Some(r.clone());
        self.bump();
        Ok(r)
    }

    pub fn update_info(&self) -> Option<UpdateCheck> {
        self.update_info.read().unwrap().clone()
    }

    /// Aplica a atualização aceita: "motor" ou "catalogo".
    pub fn apply_update(self: &Arc<Self>, item: &str) -> Result<(), MotorError> {
        if self.embutido && item == "app" {
            return Err(MotorError::Invalido("Este Ignis está embutido em outro programa: quem atualiza é o programa que o abriu.".into()));
        }
        let info = self.update_info().ok_or_else(|| MotorError::Invalido("Procure atualizações primeiro.".into()))?;
        let remoto = info.remoto.clone().ok_or_else(|| MotorError::Invalido("Procure atualizações primeiro.".into()))?;
        match item {
            "catalogo" => {
                crate::paths::write_json(&self.paths.catalog_override(), &remoto.catalogo)
                    .map_err(|e| MotorError::Falhou(e.to_string()))?;
                *self.catalog.write().unwrap() = remoto.catalogo.clone();
                self.aviso("info", format!("Catálogo de modelos atualizado (versão {}).", remoto.catalogo.versao));
                Ok(())
            }
            "motor" => {
                let novo = remoto.motores.clone();
                let me = self.clone();
                tokio::spawn(async move {
                    let atual = me.manifest();
                    let instaladas: Vec<String> =
                        atual.variantes.iter().filter(|v| me.store.installed(&atual, v).is_some()).map(|v| v.id.clone()).collect();
                    for id in &instaladas {
                        let Some(v) = novo.variant(id).cloned() else { continue };
                        let tid = format!("atualizacao:{id}");
                        let Ok(cancel) = me.task_begin(
                            &tid,
                            "atualizacao",
                            &format!("Motor {} ({})", v.backend.nome(), novo.llama_cpp.versao),
                            Some(v.tamanho_total()),
                        ) else {
                            continue;
                        };
                        let cb = |p: Progress| me.task_progress(&tid, p);
                        match me.store.install(&me.http, &novo, &v, &cancel, &cb).await {
                            Ok(_) => me.task_finish(&tid, "concluida", None),
                            Err(e) => {
                                me.task_finish(&tid, "erro", Some(e.to_string()));
                                me.aviso("erro", format!("A atualização do motor falhou: {e}. O motor atual continua funcionando."));
                                return;
                            }
                        }
                    }
                    // nunca no meio de uma conversa
                    while me.ativos() > 0 {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    if let Err(e) = crate::paths::write_json(&me.paths.engines_manifest_override(), &novo) {
                        me.aviso("erro", format!("Não consegui gravar o manifesto novo: {e}"));
                        return;
                    }
                    *me.manifest.write().unwrap() = novo.clone();
                    me.unload().await;
                    me.store.remove_other_versions(&novo.llama_cpp.versao);
                    me.aviso(
                        "info",
                        format!("Motor atualizado para o llama.cpp {}. Testando a velocidade de novo…", novo.llama_cpp.versao),
                    );
                    me.benchmark_inner().await;
                });
                Ok(())
            }
            "app" => self.atualizar_app(info),
            _ => Err(MotorError::Invalido("item precisa ser \"app\", \"motor\" ou \"catalogo\".".into())),
        }
    }

    // ---------- estado para a janela e a API ----------

    pub fn version_json(&self) -> Value {
        let m = self.manifest();
        let em_uso = self.loaded_info().map(|i| json!({"variante": i.variante, "backend": i.backend}));
        json!({
            "app": APP_VERSION,
            "nome": APP_NAME,
            "api": API_VERSION,
            "llama_cpp": {"versao": m.llama_cpp.versao, "numero": m.llama_cpp.numero, "commit": m.llama_cpp.commit},
            "motor_em_uso": em_uso,
        })
    }

    pub fn status_json(&self) -> Value {
        let (fase, fase_texto) = self.fase();
        let det = self.detection();
        let s = self.settings();
        let api = self.api_status();
        let porta = api.clone().unwrap_or(s.porta);
        let bench = self.bench();
        let ao_vivo = self.ao_vivo_json.read().unwrap().clone();
        let teste_atual = det.as_ref().map(|d| self.bench_is_current(d)).unwrap_or(false);
        let carregado = self.loaded_info();
        let motor_info = carregado.as_ref().map(|i| json!({"variante": i.variante, "backend": i.backend, "nome": i.motor_nome}));
        let modelo_info = carregado.as_ref().map(|i| {
            json!({
                "id": i.modelo_id, "nome": i.modelo_nome, "contexto": i.plano.contexto,
                "camadas_na_placa": i.plano.camadas_na_placa, "todas_na_placa": i.plano.todas_na_placa,
                "encaixe": i.plano.encaixe, "embeddings": i.embeddings, "desde": i.desde,
                "memoria_placa_mb": i.plano.memoria_placa_mb, "memoria_ram_mb": i.plano.memoria_ram_mb,
                "motivo_motor": i.motivo,
                "contexto_carregado": i.contexto_carregado, "contexto_max": i.contexto_max,
                "contexto_possivel": i.contexto_possivel, "cache_kv": i.cache_kv,
                "atencao_rapida": i.atencao_rapida, "vram_livre_bytes": i.vram_livre_bytes,
                "memoria_cache_bytes": i.memoria_cache_bytes, "pedido": i.pedido,
            })
        });
        let proximo_motor = self.engine_order().first().map(|(c, _)| json!({"variante": c.variante, "nome": c.nome, "backend": c.backend}));
        json!({
            "app": {"nome": APP_NAME, "versao": APP_VERSION, "api": API_VERSION},
            "fase": fase,
            "fase_texto": fase_texto,
            "pausado": self.is_paused(),
            "api": {"rodando": api.is_ok(), "porta": porta, "erro": api.err(), "endereco": format!("http://127.0.0.1:{porta}/v1")},
            "porta": porta,
            "sistema": det.as_ref().map(|d| &d.sistema),
            "placa": det.as_ref().and_then(|d| d.principal()),
            "placas": det.as_ref().map(|d| &d.placas),
            "ram": det.as_ref().map(|d| json!({"total_mb": d.ram_total_mb,
                "livre_mb": ao_vivo.as_ref().and_then(|a| a["ram_livre_mb"].as_u64()).unwrap_or(d.ram_livre_mb)})),
            "motor": motor_info,
            "proximo_motor": proximo_motor,
            "motor_forcado": s.motor_forcado,
            "llama_cpp": self.manifest().llama_cpp.versao,
            "modelo": modelo_info,
            "ultimo_carregamento": self.ultimo_carregamento.read().unwrap().clone(),
            "velocidade": self.velocidade.read().unwrap().clone(),
            "teste": {
                "feito": bench.is_some(),
                "atual": teste_atual,
                "quando": bench.as_ref().map(|b| b.quando),
                "resultados": bench.as_ref().map(|b| b.resultados.clone()).unwrap_or_default(),
                "ordem": bench.as_ref().map(|b| b.ordem.clone()).unwrap_or_default(),
                "modelo_nome": bench.as_ref().and_then(|b| b.modelo_nome.clone()),
            },
            "aceleradores": self.aceleradores_json(),
            "vram": det.as_ref().and_then(|d| d.principal()).map(|g| json!({
                "placa": g.nome, "total_mb": g.vram_total_mb,
                "livre_mb": ao_vivo.as_ref().and_then(|a| a["vram_livre_mb"].as_u64()).or(g.vram_livre_mb),
                "livre_mb_deteccao": g.vram_livre_mb,
            })),
            "ao_vivo": ao_vivo,
            "embutido": self.embutido,
            "somente_uso_comercial": s.somente_uso_comercial,
            "reserva": self.reserva_json(),
            "modelos_carregados": self.carregados_json(),
            "precisa_preparar": self.needs_preparation(),
            "audio": self.audio_status_json(),
            "tarefas": self.tarefas(),
            "avisos": self.avisos(),
            "atualizacao": self.update_info(),
            "instalacao": self.instalacao_json(),
            "requisicoes_ativas": self.ativos(),
            "detectado": det.is_some(),
        })
    }

    /// Mede memória livre (placa e RAM) e o processador de cada motor rodando agora.
    /// No máximo uma vez a cada 2 s; quem chama junto espera e usa a mesma medida.
    pub async fn medir_ao_vivo(&self) {
        let mut med = self.ao_vivo.lock().await;
        if med.quando.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        // (papel, executável, pid) de cada motor que dá para ver agora (um carregando fica de fora)
        let mut procs: Vec<(String, String, u32)> = Vec::new();
        let nome_exe = |sv: &Server| sv.spec.exe.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for (sl, papel) in [(SLOT_CONVERSA, "conversa"), (SLOT_EMBEDDINGS, "embeddings")] {
            if let Ok(g) = self.loaded[sl].try_lock() {
                if let Some(pid) = g.as_ref().and_then(|l| l.server.pid()) {
                    procs.push((papel.into(), nome_exe(&g.as_ref().unwrap().server), pid));
                }
            }
        }
        for f in crate::audio::Familia::TODAS {
            if let Ok(g) = self.audio_slots[f.indice()].try_lock() {
                if let Some(r) = g.as_ref() {
                    if let Some(pid) = r.server.pid() {
                        procs.push((f.chave().into(), nome_exe(&r.server), pid));
                    }
                }
            }
        }
        // processo novo: precisa de duas leituras para ter o uso
        let novos: Vec<u32> = procs.iter().map(|p| p.2).filter(|p| !med.conhece(*p)).collect();
        if !novos.is_empty() {
            for p in novos {
                med.cpu_pct(p);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let processos: Vec<Value> = procs
            .iter()
            .map(|(papel, nome, pid)| json!({"papel": papel, "nome": nome, "pid": pid, "cpu_pct": med.cpu_pct(*pid)}))
            .collect();
        med.manter_so(&procs.iter().map(|p| p.2).collect::<Vec<_>>());
        let cpu_total: f64 = processos.iter().filter_map(|p| p["cpu_pct"].as_f64()).sum();
        let (ram_total, ram_livre) = if self.detection_override.is_some() {
            self.detection().map(|d| (d.ram_total_mb, d.ram_livre_mb)).unwrap_or((0, 0))
        } else {
            crate::util::system_memory_mb()
        };
        let placa = self.detection().and_then(|d| d.principal().cloned());
        let vram_livre = match &placa {
            Some(g) if self.detection_override.is_none() => gpu::vram_livre_agora(g).await.or(g.vram_livre_mb),
            Some(g) => g.vram_livre_mb,
            None => None,
        };
        med.quando = Some(std::time::Instant::now());
        *self.ao_vivo_json.write().unwrap() = Some(json!({
            "quando": now_unix(),
            "vram_total_mb": placa.as_ref().and_then(|g| g.vram_total_mb),
            "vram_livre_mb": vram_livre,
            "ram_total_mb": ram_total,
            "ram_livre_mb": ram_livre,
            "nucleos": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            "cpu_motores_pct": (cpu_total * 10.0).round() / 10.0,
            "processos": processos,
        }));
    }

    /// Com `somente_uso_comercial` ligado, recusa modelo cuja licença proíbe uso comercial.
    /// "condicional" (condições ou licença não informada) passa: a nota explica.
    pub fn conferir_licenca(&self, nome: &str, uso: &str) -> Result<(), MotorError> {
        if uso == crate::licenca::NAO && self.settings().somente_uso_comercial {
            return Err(MotorError::LicencaNaoComercial(format!(
                "A licença de {nome} proíbe uso comercial, e este Ignis está em \"somente uso comercial\". \
                 Escolha outro modelo ou desligue a opção em /motor/config."
            )));
        }
        Ok(())
    }

    /// Uso comercial de um modelo instalado: do catálogo (escolhido a dedo) ou pela licença
    /// que veio do Hugging Face ou do próprio arquivo.
    pub fn uso_comercial_de(&self, m: &InstalledModel) -> crate::licenca::UsoComercial {
        if let Origem::Catalogo { id } = &m.origem {
            if let Some(c) = self.catalog().get(id) {
                return crate::licenca::do_catalogo(c);
            }
        }
        // modelo do catálogo achado no computador (mesmo SHA-256)
        if let Some(sha) = &m.sha256 {
            if let Some(c) = self.catalog().modelos.iter().find(|c| c.sha256.eq_ignore_ascii_case(sha)) {
                return crate::licenca::do_catalogo(c);
            }
        }
        crate::licenca::classificar(m.licenca.as_deref())
    }

    /// Aceleradores desta máquina (pedido da Fornalha): para cada um, se a placa existe para ele
    /// (`existe`), se o Ignis consegue usá-lo agora (`disponivel`), se o motor já está baixado e,
    /// se não der, o motivo e a dica.
    pub fn aceleradores_json(&self) -> Value {
        let det = self.detection();
        let cands = self.candidates();
        let tem = |v: gpu::Vendor| det.as_ref().is_some_and(|d| d.placas.iter().any(|g| g.fabricante == v));
        let mut out = serde_json::Map::new();
        for (chave, backend, existe) in [
            ("cuda", Backend::Cuda, tem(gpu::Vendor::Nvidia)),
            ("rocm", Backend::Rocm, tem(gpu::Vendor::Amd)),
            ("vulkan", Backend::Vulkan, det.as_ref().is_some_and(|d| d.principal().is_some())),
            ("processador", Backend::Cpu, true),
        ] {
            // o primeiro disponível (CUDA pode ter mais de uma versão); senão o primeiro listado
            let c = cands.iter().filter(|c| c.backend == backend).max_by_key(|c| c.disponivel);
            out.insert(
                chave.into(),
                json!({
                    "existe": existe || c.is_some_and(|c| c.disponivel),
                    "disponivel": c.is_some_and(|c| c.disponivel),
                    "motor_instalado": c.is_some_and(|c| self.engine_exe(&c.variante).is_some()),
                    "variante": c.map(|c| c.variante.clone()),
                    "motivo": c.map(|c| c.motivo.clone()),
                    "dica": c.and_then(|c| c.dica.clone()),
                }),
            );
        }
        let em_uso = self.loaded_info().map(|i| match i.backend {
            Backend::Cuda => "cuda",
            Backend::Rocm => "rocm",
            Backend::Vulkan => "vulkan",
            Backend::Proprio => "proprio",
            Backend::Cpu => "processador",
        });
        out.insert("em_uso".into(), json!(em_uso));
        Value::Object(out)
    }

    /// Encerra tudo (ao sair do aplicativo).
    pub async fn shutdown_all(&self) {
        self.shutdown.cancel();
        for t in self.tarefas.lock().unwrap().values() {
            t.cancel.cancel();
        }
        self.stop_requests(None);
        self.unload().await;
        self.descarregar_audio(None).await;
    }
}

fn reservada_erro(r: &Reserva) -> MotorError {
    let resta = r.ate.saturating_sub(now_unix());
    let min = resta.div_ceil(60);
    MotorError::Reservada(format!(
        "A placa está reservada para outro programa por mais {min} min. Libere com POST /motor/reservar/liberar ou espere acabar."
    ))
}
