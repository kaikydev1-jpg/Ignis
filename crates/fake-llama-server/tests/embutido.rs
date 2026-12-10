//! Pedidos do OpenMesh (Ignis embutido): senha na API, "somente uso comercial", medidas ao
//! vivo no estado, atualizador desligado e modelos do Ignis instalado como fonte.

mod comum;

use std::time::{Duration, Instant};

use comum::*;
use ignis_core::service::PastasLocais;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn modelo_com_licenca(dir: &std::path::Path, nome: &str, licenca: &str) -> std::path::PathBuf {
    use ignis_core::gguf::{write_test_gguf, Value as G};
    let p = dir.join(format!("{nome}.gguf"));
    write_test_gguf(
        &p,
        &[
            ("general.architecture", G::Str("qwen3".into())),
            ("general.name", G::Str(nome.into())),
            ("general.license", G::Str(licenca.into())),
            ("qwen3.block_count", G::Int(28)),
            ("qwen3.context_length", G::Int(40960)),
            ("qwen3.embedding_length", G::Int(1024)),
            ("qwen3.attention.head_count", G::Int(16)),
            ("qwen3.attention.head_count_kv", G::Int(8)),
        ],
    )
    .unwrap();
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn senha_protege_todas_as_rotas() {
    let amb = ambiente(Opcoes { token: Some("s3gredo".into()), ..Default::default() });
    let m = &amb.motor;
    let mm = m.clone();
    tokio::spawn(async move { ignis_core::api::serve(mm).await });
    let base = format!("http://127.0.0.1:{}", m.settings().porta);
    let c = cliente();
    let t0 = Instant::now();
    while c.get(format!("{base}/motor/versao")).bearer_auth("s3gredo").send().await.map(|r| !r.status().is_success()).unwrap_or(true) {
        assert!(t0.elapsed() < Duration::from_secs(10), "API não subiu");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for rota in ["/", "/v1/models", "/motor/estado", "/motor/config"] {
        let r = c.get(format!("{base}{rota}")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401, "{rota} sem senha");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "token_invalido");
        let r = c.get(format!("{base}{rota}")).bearer_auth("errada").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 401, "{rota} com senha errada");
        let r = c.get(format!("{base}{rota}")).bearer_auth("s3gredo").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "{rota} com a senha");
    }
    // o "preflight" do navegador não leva a senha
    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/models"))
        .header("Origin", "http://localhost:3000")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204);
    m.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn somente_uso_comercial_recusa_o_que_nao_pode_vender() {
    let amb = ambiente(Opcoes::default());
    let m = &amb.motor;
    m.start_background();
    m.detect_now().await;
    let so = ignis_core::engine::manifest::current_os();
    let voz = |t: &str| json!({"tipo": t, "modo": "ok", "demora_subir_ms": 100});
    instalar_audio(m, &[(&format!("voz-{so}-cpu"), voz("voz")), (&format!("voz-comercial-{so}-cpu"), voz("voz-comercial"))]);
    let livre = m.import_file(&modelo_com_licenca(amb.dir.path(), "livre", "apache-2.0")).unwrap();
    let pesquisa = m.import_file(&modelo_com_licenca(amb.dir.path(), "pesquisa", "cc-by-nc-4.0")).unwrap();
    let base = subir_api(m).await;
    let c = cliente();
    let conversar = |id: &str| {
        c.post(format!("{base}/v1/chat/completions"))
            .json(&json!({"model": id, "messages": [{"role": "user", "content": "oi"}], "max_tokens": 1}))
    };

    // lista de vozes com a licença de cada modelo
    let vozes: Value = c.get(format!("{base}/v1/audio/voices")).send().await.unwrap().json().await.unwrap();
    let modelo = |id: &str| vozes["modelos"].as_array().unwrap().iter().find(|x| x["id"] == json!(id)).cloned().unwrap();
    assert_eq!(modelo("omnivoice")["uso_comercial"], "nao", "{vozes}");
    assert_eq!(modelo("omnivoice")["clonagem"], true);
    assert_eq!(modelo("chatterbox")["uso_comercial"], "sim", "{vozes}");

    // desligado (padrão): tudo funciona
    assert_eq!(conversar(&pesquisa).send().await.unwrap().status().as_u16(), 200);

    let r: Value =
        c.post(format!("{base}/motor/config")).json(&json!({"somente_uso_comercial": true})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["somente_uso_comercial"], true, "{r}");
    let st: Value = c.get(format!("{base}/motor/estado")).send().await.unwrap().json().await.unwrap();
    assert_eq!(st["somente_uso_comercial"], true);

    let r = conversar(&pesquisa).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "licenca_nao_comercial", "{v}");
    assert_eq!(conversar(&livre).send().await.unwrap().status().as_u16(), 200);

    // voz: o OmniVoice (CC BY-NC) é recusado, o Chatterbox (MIT) fala
    let r = c.post(format!("{base}/v1/audio/speech")).json(&json!({"model": "omnivoice", "input": "Olá"})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "licenca_nao_comercial");
    let r = c.post(format!("{base}/v1/audio/speech")).json(&json!({"model": "chatterbox", "input": "Olá"})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let r = c.post(format!("{base}/motor/audio/preparar")).json(&json!({"familias": ["voz"]})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403, "não baixa o que seria recusado");

    // desligar volta ao normal
    c.post(format!("{base}/motor/config")).json(&json!({"somente_uso_comercial": false})).send().await.unwrap();
    assert_eq!(conversar(&pesquisa).send().await.unwrap().status().as_u16(), 200);
    m.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn estado_traz_memoria_e_processador_ao_vivo() {
    let amb = ambiente(Opcoes::default());
    let m = &amb.motor;
    let id = m.import_file(&modelo_gguf(amb.dir.path(), "cerebro", false)).unwrap();
    let base = subir_api(m).await;
    let c = cliente();
    let st: Value = c.get(format!("{base}/motor/estado")).send().await.unwrap().json().await.unwrap();
    assert_eq!(st["ao_vivo"]["processos"], json!([]), "nada carregado: {}", st["ao_vivo"]);
    m.ensure_loaded(&id).await.unwrap();
    // a medida vale por 2 s
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let st: Value = c.get(format!("{base}/motor/estado")).send().await.unwrap().json().await.unwrap();
    let av = &st["ao_vivo"];
    assert_eq!(av["vram_livre_mb"], 7800, "{av}");
    assert_eq!(av["ram_livre_mb"], 24000);
    assert_eq!(st["vram"]["livre_mb"], 7800);
    let p = &av["processos"][0];
    assert_eq!(p["papel"], "conversa", "{av}");
    assert!(p["pid"].as_u64().unwrap() > 0);
    assert!(!p["nome"].as_str().unwrap().is_empty());
    assert!(p["cpu_pct"].is_number(), "duas leituras na primeira vez: {p}");
    assert!(av["nucleos"].as_u64().unwrap() >= 1);
    m.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn embutido_nao_liga_atualizador_nem_abrir_com_o_computador() {
    let amb = ambiente(Opcoes { embutido: true, config: json!({"procurar_atualizacoes": true}), ..Default::default() });
    let m = &amb.motor;
    let s = m.settings();
    assert!(!s.procurar_atualizacoes && !s.abrir_com_computador, "{s:?}");
    let base = subir_api(m).await;
    let c = cliente();
    let r: Value = c
        .post(format!("{base}/motor/config"))
        .json(&json!({"abrir_com_computador": true, "procurar_atualizacoes": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!((r["abrir_com_computador"].clone(), r["procurar_atualizacoes"].clone()), (json!(false), json!(false)), "{r}");
    let r = c.post(format!("{base}/motor/atualizacoes/aplicar")).json(&json!({"item": "app"})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 400);
    assert!(r.json::<Value>().await.unwrap()["erro"].as_str().unwrap().contains("embutido"));
    let st: Value = c.get(format!("{base}/motor/estado")).send().await.unwrap().json().await.unwrap();
    assert_eq!(st["embutido"], true);
    m.shutdown_all().await;
}

/// Com o Ignis instalado no mesmo computador, o embutido usa os modelos dele sem baixar de novo.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn modelos_do_ignis_instalado_nao_sao_baixados_de_novo() {
    let d = tempfile::tempdir().unwrap();
    let instalado = d.path().join("ignis-instalado");
    std::fs::create_dir_all(instalado.join("modelos")).unwrap();
    let arquivo = modelo_gguf(&instalado.join("modelos"), "Qwen3-0.6B-Q8_0", false);
    let bytes = std::fs::read(&arquivo).unwrap();
    let sha = hex::encode(Sha256::digest(&bytes));
    let reg = json!([{
        "id": "qwen3-0.6b", "nome": "Qwen3 0.6B", "arquivo": arquivo, "tamanho": bytes.len(), "sha256": sha,
        "origem": {"tipo": "catalogo", "id": "qwen3-0.6b"}, "embeddings": false, "info": null, "instalado_em": 1
    }]);
    std::fs::write(instalado.join("modelos.json"), serde_json::to_vec(&reg).unwrap()).unwrap();
    let antes = std::fs::read(instalado.join("modelos.json")).unwrap();
    let catalogo = catalogo_com(&[("qwen3-0.6b", "Qwen3 0.6B", "Qwen3-0.6B-Q8_0.gguf", &sha, bytes.len() as u64, true)]);
    let amb = ambiente_com(
        Opcoes { catalog: Some(catalogo), ..Default::default() },
        Some(PastasLocais { ignis: vec![instalado.clone()], ..Default::default() }),
    );
    let m = &amb.motor;
    m.detect_now().await;
    // aparece entre os modelos do computador
    let (_, lista) = ignis_core::api::call(m.clone(), "GET", "/motor/modelos/computador", None).await;
    let achado = lista["modelos"].as_array().unwrap().iter().find(|x| x["fonte"] == "ignis").cloned();
    assert_eq!(achado.unwrap_or_else(|| panic!("{lista}"))["nome"], "Qwen3 0.6B");
    assert_eq!(m.preparation_plan()["modelo_teste"]["ja_no_computador"], "Ignis instalado");
    // baixar pelo catálogo: usa o arquivo do Ignis instalado, sem download
    m.start_model_download("qwen3-0.6b").unwrap();
    assert!(m.tarefas().is_empty(), "não deve abrir download: {:?}", m.tarefas());
    assert!(m.installed_models().iter().any(|x| x.id == "qwen3-0.6b" && x.existe()));
    // nada mudou no Ignis instalado
    assert!(arquivo.is_file());
    assert_eq!(std::fs::read(instalado.join("modelos.json")).unwrap(), antes);
    m.remove_model("qwen3-0.6b").await.unwrap();
    assert!(arquivo.is_file(), "remover do embutido não apaga o do Ignis instalado");
}

/// Pedido do OpenMesh: mensagens do Ignis em inglês (cabeçalho por pedido ou `idioma` na
/// configuração), sem mexer na resposta do modelo.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mensagens_em_ingles() {
    let amb = ambiente(Opcoes::default());
    let m = &amb.motor;
    m.start_background();
    m.detect_now().await;
    let id = m.import_file(&modelo_com_licenca(amb.dir.path(), "livre", "apache-2.0")).unwrap();
    let base = subir_api(m).await;
    let c = cliente();
    let conversar = |modelo: &str, idioma: Option<&str>| {
        let r = c
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({"model": modelo, "messages": [{"role": "user", "content": "oi"}], "max_tokens": 4}));
        match idioma {
            Some(i) => r.header("x-ignis-idioma", i),
            None => r,
        }
    };
    let erro = |v: &Value| (v["error"]["message"].as_str().unwrap().to_string(), v["erro"].as_str().unwrap().to_string());

    // padrão: português
    let v: Value = conversar("nao-existe", None).send().await.unwrap().json().await.unwrap();
    assert!(erro(&v).0.starts_with("O modelo \"nao-existe\" não está instalado"), "{v}");
    let pt: Value = conversar(&id, None).send().await.unwrap().json().await.unwrap();

    // inglês só neste pedido
    let r = conversar("nao-existe", Some("en")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    let v: Value = r.json().await.unwrap();
    let ingles = "The model \"nao-existe\" is not installed. See the installed models at /v1/models.";
    assert_eq!(erro(&v), (ingles.to_string(), ingles.to_string()), "{v}");
    assert_eq!(v["error"]["code"], "model_not_found", "o código não muda");
    let en: Value = conversar(&id, Some("en")).send().await.unwrap().json().await.unwrap();
    assert_eq!(en["choices"][0]["message"]["content"], pt["choices"][0]["message"]["content"], "resposta do modelo intacta");

    // inglês na configuração (para todos os pedidos), e o cabeçalho ainda vale mais
    let r: Value = c.post(format!("{base}/motor/config")).json(&json!({"idioma": "en"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["idioma"], "en", "{r}");
    let v: Value = conversar("nao-existe", None).send().await.unwrap().json().await.unwrap();
    assert_eq!(erro(&v).0, ingles);
    let v: Value = conversar("nao-existe", Some("pt-BR")).send().await.unwrap().json().await.unwrap();
    assert!(erro(&v).0.starts_with("O modelo"), "{v}");
    let r = c.post(format!("{base}/motor/config")).json(&json!({"idioma": "fr"})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(r.json::<Value>().await.unwrap()["erro"], "\"idioma\" must be \"pt-BR\" or \"en\".");

    // estado e erros do motor
    c.post(format!("{base}/motor/pausar")).send().await.unwrap();
    let st: Value = c.get(format!("{base}/motor/estado")).send().await.unwrap().json().await.unwrap();
    assert_eq!((st["fase"].as_str(), st["fase_texto"].as_str(), st["idioma"].as_str()), (Some("pausado"), Some("Paused"), Some("en")));
    assert!(st["avisos"].to_string().contains("Ignis paused: the model was unloaded"), "{}", st["avisos"]);
    let v: Value = conversar(&id, None).send().await.unwrap().json().await.unwrap();
    assert_eq!(erro(&v).0, "Ignis is paused. Click Resume on the icon near the clock.");
    c.post(format!("{base}/motor/retomar")).send().await.unwrap();
    m.shutdown_all().await;
}
