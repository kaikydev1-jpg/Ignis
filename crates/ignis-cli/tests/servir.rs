//! `ignis-cli servir` embutido (como o OpenMesh abre): porta livre com linha JSON de pronto,
//! senha, pasta própria e saída quando o programa pai fecha o stdin.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CLI: &str = env!("CARGO_BIN_EXE_ignis-cli");

fn abrir(pasta: &std::path::Path, extra: &[&str]) -> Child {
    Command::new(CLI)
        .args(["servir", "--embutido", "--pasta"])
        .arg(pasta)
        .args(extra)
        .env_remove("IGNIS_HOME")
        .env_remove("IGNIS_TOKEN")
        .env("RUST_LOG", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn primeira_linha(c: &mut Child) -> serde_json::Value {
    let mut l = String::new();
    BufReader::new(c.stdout.as_mut().unwrap()).read_line(&mut l).unwrap();
    serde_json::from_str(&l).unwrap_or_else(|e| panic!("linha não é JSON ({e}): {l:?}"))
}

/// GET simples (sem dependências): devolve (status, corpo).
fn get(porta: u16, rota: &str, token: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", porta)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    write!(s, "GET {rota} HTTP/1.1\r\nHost: 127.0.0.1:{porta}\r\n{auth}Connection: close\r\n\r\n").unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let status = r.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    (status, r.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default())
}

fn esperar_sair(c: &mut Child, limite: Duration) -> std::process::ExitStatus {
    let t0 = Instant::now();
    loop {
        if let Some(st) = c.try_wait().unwrap() {
            return st;
        }
        if t0.elapsed() > limite {
            let _ = c.kill();
            panic!("o Ignis não saiu em {limite:?}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn embutido_porta_livre_senha_e_sai_com_o_pai() {
    let d = tempfile::tempdir().unwrap();
    let mut c = abrir(d.path(), &["--porta", "0", "--token", "s3gredo"]);
    let pronto = primeira_linha(&mut c);
    assert_eq!(pronto["ignis"], "pronto", "{pronto}");
    assert_eq!(pronto["api"], 1);
    assert_eq!(pronto["token"], true);
    let porta = pronto["porta"].as_u64().unwrap() as u16;
    assert!(porta > 0);

    assert_eq!(get(porta, "/motor/estado", None).0, 401);
    let (st, corpo) = get(porta, "/motor/estado", Some("s3gredo"));
    assert_eq!(st, 200, "{corpo}");
    let v: serde_json::Value = serde_json::from_str(&corpo).unwrap();
    assert_eq!(v["embutido"], true);
    assert_eq!(v["porta"], porta);
    assert!(v["ao_vivo"]["ram_total_mb"].as_u64().unwrap() > 0, "{}", v["ao_vivo"]);
    // tudo na pasta pedida
    assert!(d.path().join("dados").is_dir());

    // o programa pai fechou o stdin: o Ignis sai sozinho
    drop(c.stdin.take());
    let st = esperar_sair(&mut c, Duration::from_secs(30));
    assert!(st.success(), "{st:?}");
}

#[test]
fn porta_ocupada_avisa_na_linha_e_sai_com_erro() {
    let d = tempfile::tempdir().unwrap();
    let ocupada = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let porta = ocupada.local_addr().unwrap().port().to_string();
    let mut c = abrir(d.path(), &["--porta", &porta]);
    let linha = primeira_linha(&mut c);
    assert_eq!(linha["ignis"], "erro", "{linha}");
    assert!(linha["mensagem"].as_str().unwrap().contains(&porta));
    let st = esperar_sair(&mut c, Duration::from_secs(30));
    assert_eq!(st.code(), Some(1));

    // a mesma linha em inglês com --idioma en (pedido do OpenMesh)
    let mut c = abrir(d.path(), &["--porta", &porta, "--idioma", "en"]);
    let linha = primeira_linha(&mut c);
    let msg = linha["mensagem"].as_str().unwrap();
    assert!(msg.starts_with(&format!("Port {porta} is already in use by another program")), "{linha}");
    assert_eq!(esperar_sair(&mut c, Duration::from_secs(30)).code(), Some(1));
}

#[test]
fn sai_quando_o_processo_pai_some() {
    let d = tempfile::tempdir().unwrap();
    // um "pai" de mentira que termina logo
    let mut pai = if cfg!(windows) {
        Command::new("cmd").args(["/C", "ping -n 3 127.0.0.1 >NUL"]).spawn().unwrap()
    } else {
        Command::new("sleep").arg("2").spawn().unwrap()
    };
    let pid = pai.id().to_string();
    let mut c = abrir(d.path(), &["--porta", "0", "--pai", &pid]);
    assert_eq!(primeira_linha(&mut c)["ignis"], "pronto");
    pai.wait().unwrap();
    // o stdin continua aberto: quem manda sair é o pai que sumiu
    let st = esperar_sair(&mut c, Duration::from_secs(30));
    assert!(st.success(), "{st:?}");
    drop(c.stdin.take());
}
