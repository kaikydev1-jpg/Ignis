//! Medidas ao vivo para `/motor/estado` (pedido do OpenMesh): processador dos motores
//! (llama-server, tts-server, whisper-server, sd-server) e se um processo ainda existe.

use std::collections::HashMap;
use std::time::Instant;

/// Guarda a medida anterior de cada processo para calcular o uso entre duas medidas.
#[derive(Default)]
pub struct Medidor {
    anterior: HashMap<u32, (f64, Instant)>,
    /// Quando foi a última medida completa.
    pub quando: Option<Instant>,
}

impl Medidor {
    /// Uso de processador desde a medida anterior deste processo, em % de um núcleo
    /// (100 = um núcleo inteiro; passa de 100 com vários núcleos). `None` na primeira vez.
    pub fn cpu_pct(&mut self, pid: u32) -> Option<f64> {
        let agora = Instant::now();
        let seg = tempo_cpu_seg(pid)?;
        let pct = self.anterior.get(&pid).and_then(|(s0, t0)| {
            let dt = agora.duration_since(*t0).as_secs_f64();
            (dt > 0.05).then(|| ((seg - s0).max(0.0) / dt * 1000.0).round() / 10.0)
        });
        self.anterior.insert(pid, (seg, agora));
        pct
    }

    /// Já tem uma medida anterior deste processo?
    pub fn conhece(&self, pid: u32) -> bool {
        self.anterior.contains_key(&pid)
    }

    /// Esquece processos que já saíram.
    pub fn manter_so(&mut self, pids: &[u32]) {
        self.anterior.retain(|p, _| pids.contains(p));
    }
}

/// Segundos de processador (usuário + sistema) gastos pelo processo até agora.
pub fn tempo_cpu_seg(pid: u32) -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        tempo_do_stat(&stat, if ticks > 0 { ticks as f64 } else { 100.0 })
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, FILETIME};
        use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let r = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
            let _ = CloseHandle(h);
            r.ok()?;
            let t = |f: FILETIME| (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 1e7;
            Some(t(k) + t(u))
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

/// `/proc/<pid>/stat`: utime e stime são os campos 14 e 15 (o nome entre parênteses pode ter espaços).
pub fn tempo_do_stat(stat: &str, ticks_por_seg: f64) -> Option<f64> {
    let depois = &stat[stat.rfind(')')? + 1..];
    let campos: Vec<&str> = depois.split_whitespace().collect();
    let utime: f64 = campos.get(11)?.parse().ok()?;
    let stime: f64 = campos.get(12)?.parse().ok()?;
    Some((utime + stime) / ticks_por_seg)
}

/// O processo ainda existe? (para `ignis-cli servir --pai PID`)
pub fn processo_vivo(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // 0 e negativos seriam "o grupo de processos", não um processo
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
            let mut code = 0u32;
            let r = GetExitCodeProcess(h, &mut code);
            let _ = CloseHandle(h);
            r.is_ok() && code == STILL_ACTIVE.0 as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_o_tempo_do_stat_mesmo_com_espaco_no_nome() {
        let stat = "1234 (llama server) S 1 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 8 0 100 0 0";
        assert_eq!(tempo_do_stat(stat, 100.0), Some(3.0));
        assert_eq!(tempo_do_stat("lixo", 100.0), None);
    }

    #[test]
    fn mede_o_proprio_processo() {
        let eu = std::process::id();
        assert!(processo_vivo(eu));
        assert!(!processo_vivo(0x3FFF_FFF0), "pid que não existe");
        assert!(!processo_vivo(0));
        let mut m = Medidor::default();
        if tempo_cpu_seg(eu).is_some() {
            assert_eq!(m.cpu_pct(eu), None, "primeira medida não tem comparação");
            let t0 = Instant::now();
            while t0.elapsed().as_millis() < 120 {
                std::hint::black_box((0..1000).sum::<u64>());
            }
            let pct = m.cpu_pct(eu).unwrap();
            assert!(pct > 10.0, "o laço ocupado gastou processador: {pct}");
        }
    }
}
