# Teste do criador

Coisas que **só uma máquina de verdade prova** (placa de vídeo real, bandeja
real, reiniciar o computador). Tudo o que dava para testar sem placa já foi
testado (veja ESTADO.md). Cada passo diz o que fazer e o que deve acontecer.

Se algo der diferente: na janela do Ignis, seção **Placa → Copiar relatório**,
e cole o relatório junto com o que aconteceu.

---

## 0. Instalar
Baixe na versão oficial: https://github.com/kaikydev1-jpg/Ignis/releases/latest
(ou numa versão de teste, em Actions → Instaladores → Artifacts).

| Sistema | Como instalar | Deve acontecer |
|---|---|---|
| Windows 10/11 | Rodar `Ignis-Windows.exe` | **Não** pede administrador. Ao terminar, o Ignis abre. |
| Fedora 44 Workstation | `sudo dnf install ./Ignis-Fedora.rpm` | Instala puxando `webkit2gtk4.1` e `libayatana-appindicator-gtk3`. |
| Fedora Atomic (Silverblue/Kinoite/Bazzite) | `flatpak install --user ./Ignis-Flatpak.flatpak` (recomendado) | Instala sem reiniciar. Abra pelo menu de aplicativos. |
| Fedora Atomic, alternativa | `sudo rpm-ostree install ./Ignis-Fedora.rpm` e reiniciar | Funciona como no Fedora normal (e permite ROCm). |
| Outras distros | `chmod +x Ignis-Linux.AppImage` e abrir | Abre sem instalar nada (não precisa de libfuse2). |
| **Matsu OS** | `curl -fsSL https://github.com/kaikydev1-jpg/Ignis/releases/latest/download/instalar.sh \| bash` | Mostra "Sistema: Matsu 27 OS", baixa o `Ignis-Matsu-OS.flatpak`, confere o SHA-256 e instala. Também dá para abrir o arquivo na loja do sistema. |

**GNOME (Fedora Workstation/Silverblue):** o ícone perto do relógio precisa da
extensão AppIndicator.
- Fedora: `sudo dnf install gnome-shell-extension-appindicator`, sair e entrar
  de novo na sessão, e ligar em "Extensões".
- Atomic: instale a extensão pelo app "Gerenciador de Extensões" (Flathub) ou
  `sudo rpm-ostree install gnome-shell-extension-appindicator` e reinicie.
- KDE (Kinoite, Bazzite KDE) já mostra o ícone sem extensão.

## 1. Ícone na bandeja e janela (Windows e Fedora)
- **Sem a barra cinza do sistema:** o topo é do próprio Ignis, na mesma cor do app, com os botões minimizar, maximizar e fechar à direita.
- O visual da janela deve ser **igual** nos dois sistemas (fonte, cores, layout). Só os botões da janela mudam para ficar no jeito de cada sistema:
  - Windows: estilo Windows 11;
  - Linux: segue o lado, a ordem e o estilo do seu sistema. Botões à esquerda ou tema estilo Mac → bolinhas coloridas no topo da lateral; GNOME → botões redondos; KDE → setas.
  - **Matsu OS:** o Ignis reconhece o sistema pelo nome e usa o estilo "Matsu OS", com as cores da referência:
    - em uso: vermelha, amarela e verde;
    - mouse em cima: ×, − e os dois triângulos;
    - em segundo plano: cinza (`#59545d` no escuro, `#c9c9cf` no claro).

    Se não reconhecer, me mande a saída de `cat /etc/os-release`.
  - Se não ficar igual ao do seu sistema: escolha em **Motor → Botões da janela** e me mande a saída de
    `gsettings get org.gnome.desktop.wm.preferences button-layout` e `gsettings get org.gnome.desktop.interface gtk-theme`.
- Teste da barra:
  - arrastar pelo topo (ou pelo logo) move a janela;
  - duplo clique no topo maximiza e outro duplo clique restaura;
  - o botão do meio vira "restaurar" (dois quadradinhos) quando maximizada;
  - passar o mouse no X deixa ele vermelho;
  - as bordas e os cantos redimensionam;
  - no Windows 11: cantos arredondados, sombra, e arrastar até a borda da tela encaixa a janela (Aero Snap).

1. Abra o Ignis.
   - **Esperado:** ícone de chama perto do relógio e a janela aberta.
2. Feche a janela no X.
   - **Esperado:** a janela some e o ícone continua lá.
3. Clique com o botão direito no ícone.
   - **Esperado:** menu com **Abrir Ignis**, **Modelo: nenhum** (cinza), **Pausar**, **Descarregar modelo** (cinza) e **Sair**.
4. Clique em **Abrir Ignis**.
   - **Esperado:** a janela volta.
5. Abra o Ignis de novo pelo menu Iniciar ou de aplicativos.
   - **Esperado:** não abre um segundo Ignis; só traz a janela para a frente.
6. Gerenciador de Tarefas (Windows) ou `ps -o rss,cmd -C ignis` (Linux), **com a janela fechada e sem modelo**.
   - **Esperado:** o Ignis usa menos de 100 MB (≈60 MB no teste em Linux).

## 2. Preparar e testar a velocidade
1. Na janela, clique em **Preparar o Ignis**.
   - **Esperado:** baixa só os motores da sua placa e o Qwen3 0.6B (610 MB), depois "Testando o motor…" e um aviso "Teste concluído: o motor X foi o mais rápido".
2. Veja a seção **Placa**.
   - **Esperado:** nome da placa, memória de vídeo, driver e tabela com tokens/s de cada motor.

### 2a. RX 580 (Vulkan)
- **Esperado em "Motores para esta máquina":**
  - ROCm/HIP **indisponível** ("Sua placa (gfx803) não é suportada pelo ROCm");
  - Vulkan **disponível**;
  - Processador disponível.
- **Teste geral (modelo pequeno):** pode dar o processador na frente (no relatório do Valkode: Processador 68,2 contra Vulkan 37,5 tokens/s). Isso só vale para modelos pequenos.
- **Com um modelo grande que cabe na placa (ex.: Qwen3 8B):** carregue e veja em **Status**.
  - **Esperado:** "No motor Vulkan… (escolhido porque o modelo cabe na placa)", com cerca de 16 tokens/s.
- **Testar velocidade:** em **Modelos**, clique em "Testar velocidade" no 8B.
  - **Esperado:** "Velocidade neste modelo: **Vulkan** ~16 · Processador ~8"; daí em diante o 8B usa o mais rápido medido.
- **Tempo de carregamento:** descarregue e carregue o 8B duas vezes seguidas.
  - **Esperado:** **Status** mostra "Carregou em N s". A segunda vez é bem mais rápida (o arquivo já está na memória e o driver já preparou o Vulkan).
  - Os detalhes de cada etapa ficam em `http://127.0.0.1:11470/motor/estado` → `ultimo_carregamento`.
- Fedora sem Vulkan: aparece a dica `sudo dnf install vulkan-loader mesa-vulkan-drivers`.

### 2b. AMD com ROCm (RX 6600 / 7600 / 9060 XT)
- **Fedora 44:** instale o ROCm do Fedora com `sudo dnf install rocm-hip hipblas rocblas`, depois `sudo usermod -aG render,video $USER`, saia e entre de novo na sessão.
  - **Esperado:** ROCm/HIP **disponível**. O teste mede ROCm e Vulkan e escolhe o mais rápido (as duas velocidades aparecem na tabela).
- **Windows** (RX 6600/7600/9060 XT, driver Adrenalin recente):
  - **Esperado:** ROCm/HIP disponível (placas da lista oficial). O teste compara com o Vulkan.
- Se o ROCm falhar, o esperado é ele aparecer com o erro na tabela e o Vulkan ser escolhido.

### 2c. NVIDIA (CUDA)
- **Esperado:** "CUDA (NVIDIA)" disponível (CUDA 13 com driver 580 ou mais novo; CUDA 12 com driver mais antigo) e Vulkan disponível.
- **Esperado:** o teste escolhe o mais rápido, normalmente o CUDA.

## 3. Conversar e medir
1. Seção **Modelos** → **Recomendados**: baixe um modelo marcado "Roda bem na sua placa" (ex.: Qwen3 8B numa placa de 8 GB).
2. No meio do download, clique em **Cancelar** e depois em **Retomar download**.
   - **Esperado:** continua de onde parou e termina com o modelo em "Instalados".
3. Clique em **Carregar**.
   - **Esperado:** em **Status** aparecem "Rodando", o modelo, o motor e "Na placa: todas as camadas".
4. Converse pelo terminal (troque o modelo se baixou outro):
   ```bash
   curl http://127.0.0.1:11470/v1/chat/completions -H 'content-type: application/json' -d '{"model":"qwen3-8b","messages":[{"role":"user","content":"Explique o que é uma GPU em 2 frases. /no_think"}]}'
   ```
   - **Esperado:** a resposta chega, e em **Status** aparece a velocidade (tokens/s).

## 3b. Qualquer modelo do Hugging Face
1. Em **Modelos → Qualquer modelo do Hugging Face**, busque "gemma 3" e clique em **Ver arquivos** em `ggml-org/gemma-3-4b-it-GGUF`.
   - **Esperado:** as versões (Q4_K_M, Q8_0, F16) com tamanho, e o interruptor "Incluir visão/áudio".
2. Clique em **Ver se cabe** no Q4_K_M.
   - **Esperado:** a avaliação muda de "(estimativa)" para o resultado exato.
3. Baixe com "Incluir visão/áudio" ligado e carregue. Mande uma imagem pela API (formato OpenAI, `image_url` em base64).
   - **Esperado:** o modelo descreve a imagem.
4. Modelo que pede aceite: busque "google gemma qat gguf" e tente baixar `google/gemma-3-4b-it-qat-q4_0-gguf` **sem conta**.
   - **Esperado:** a mensagem diz para aceitar os termos e conectar a conta.
5. Aceite os termos no site e crie um token de leitura em huggingface.co/settings/tokens. Cole o token em **Motor → Conta do Hugging Face** e baixe de novo.
   - **Esperado:** "Conectada como <seu usuário>" e o download funciona.

## 4. Queda para o próximo motor
1. Com um modelo carregado numa placa (ROCm, CUDA ou Vulkan), mate o processo `llama-server` (Gerenciador de Tarefas, ou `pkill llama-server`).
   - **Esperado:** em poucos segundos aparece uma linha "O motor X parou de repente (…) Passei para Y." e o modelo volta a funcionar no motor seguinte.
2. Em **Motor → Escolha do motor**, escolha manualmente outro motor.
   - **Esperado:** o próximo pedido usa esse motor.

## 5. Descarregar sozinho e pausar
1. Em **Motor → Configurações**, coloque "Descarregar depois de **1** minuto" e clique em Salvar. Carregue um modelo e espere 1 minuto.
   - **Esperado:** aviso "Modelo … descarregado depois de 1 min parado"; a memória da placa é liberada (veja no Gerenciador de Tarefas ou no `nvtop`/`radeontop`).
2. No ícone da bandeja, clique em **Pausar**.
   - **Esperado:** o item vira **Retomar**, e pedidos à API recebem "O Ignis está pausado".
3. Clique em **Retomar**.
   - **Esperado:** volta a responder.

## 6. Abrir com o computador
1. Reinicie o computador (a opção vem ligada).
   - **Esperado:** depois do login, o ícone aparece perto do relógio **sem** abrir a janela.
   - Windows: Gerenciador de Tarefas → Inicializar mostra "Ignis".
   - Linux: existe `~/.config/autostart/ignis.desktop`.
2. Desligue a opção em **Motor → Configurações** e reinicie.
   - **Esperado:** o Ignis não abre sozinho.

## 7. Modelos que já estão no computador (Ollama, Hugging Face, LM Studio)
0. Com o Qwen3 0.6B já baixado pelo Hugging Face (ou outro modelo pequeno no Ollama/LM Studio), numa instalação nova clique em **Preparar o Ignis**.
   - **Esperado:** o passo 2 diz "o modelo para o teste… já está no computador: não precisa baixar", e nenhum download de modelo começa.
1. Vá em **Modelos → Mais opções → Procurar modelos no computador**.
   - **Esperado:** a lista com os modelos do Ollama, do Hugging Face e do LM Studio, cada um com a sua etiqueta.
2. Clique em **Usar daqui** num deles e depois em **Carregar**.
   - **Esperado:** funciona sem copiar o arquivo.
3. Remova o modelo do Ignis.
   - **Esperado:** o Ollama continua com o modelo (`ollama list` mostra igual).

## 8. Ligar no Valkode
1. No Valkode, configure um provedor "OpenAI compatível" com endereço `http://127.0.0.1:11470/v1` (qualquer chave). O modelo é o id que aparece em `http://127.0.0.1:11470/v1/models`.
   - **Esperado:** o Valkode conversa com streaming e o botão de parar interrompe na hora.
2. O Valkode pode checar `http://127.0.0.1:11470/motor/versao` (detalhes em CONTRATO_VALKODE.md).

## 9. Salvar as saídas reais da placa (para os testes automáticos)
As fixtures em `crates/ignis-core/tests/fixtures/` seguem o formato real das
ferramentas, mas não foram capturadas numa placa de verdade. Nas máquinas de
teste, rode o que existir e mande os arquivos:
```bash
vulkaninfo --summary > vulkaninfo.txt
```
```bash
rocminfo > rocminfo.txt
```
```bash
nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version,pci.device_id --format=csv,noheader,nounits > nvidia-smi.csv
```
Também vale a saída de `ignis-cli detectar` (compilado a partir do código) ou o
**Copiar relatório** da janela.

## 10. Voz e transcrição (novo na 0.3.0)
1. Na janela, abra **Voz** e clique em **Preparar voz e transcrição**. Aparece o aviso da licença do OmniVoice (CC BY-NC 4.0, uso não comercial); confirme.
   - **Esperado:** baixa os motores (Vulkan e processador) e os modelos; na RX 580 (8 GB), a voz usa o **OmniVoice Q8_0** e a transcrição o **Whisper large-v3 turbo**.
2. Em **Ouvir**, clique em **Ouvir**.
   - **Esperado:** a primeira vez demora mais (carrega o modelo); a fala toca em português e a situação mostra **"Na memória: placa (Vulkan)"**. Anote o tempo que aparece embaixo ("Gerado em N s").
   - Se aparecer **"Na memória: processador"** com o aviso "A voz não subiu na placa; usando o processador", mande o **Copiar relatório** (Placa) e a pasta de registros.
3. **Clonar uma voz:** em **Clonar uma voz**, dê um nome, escreva o que você fala na gravação e escolha um WAV seu de 5 a 15 s. Salve, escolha a voz em **Ouvir** e clique em **Ouvir**.
   - **Esperado:** a fala sai parecida com a sua voz. Feche o Ignis (Sair), abra de novo: a voz continua na lista.
4. **Transcrição pelo terminal** (troque `fala.wav` por um áudio seu):
```bash
curl http://127.0.0.1:11470/v1/audio/transcriptions -F file=@fala.wav -F language=pt -F response_format=verbose_json
```
   - **Esperado:** o texto do áudio, com os trechos e os tempos.
5. Espere o tempo de "descarregar" (Motor; 10 min por padrão) sem usar.
   - **Esperado:** aviso "descarregado" e a memória de vídeo volta (veja em Placa).

## 11. Atualizar com um clique (novo na 0.3.0)
A primeira atualização de verdade será da 0.3.0 para a próxima versão. Quando ela sair:
1. Com o Ignis aberto (perto do relógio), espere até um dia ou clique no ícone → **Procurar atualizações**.
   - **Esperado:** notificação do sistema "Versão X disponível…", o item do menu vira **"Atualizar para a versão X"** e a janela mostra a faixa **Atualizar agora**.
2. Clique em **Atualizar agora** (ou no item do menu).
   - **Windows:** o Ignis fecha, instala sozinho e abre de novo.
   - **Fedora (.rpm) e Ubuntu/Debian (.deb):** o sistema pede a sua senha; depois o Ignis abre de novo.
   - **AppImage:** troca o arquivo e abre de novo.
   - **Flatpak e Matsu OS:** fecha, o Flatpak instala e o Ignis abre de novo.
   - **Fedora Atomic com o RPM em camada:** pede a senha e avisa "Reinicie o computador para usar a versão nova".
3. Em **Motor → Sobre**, confira o número da versão nova.
   - Se algo falhar, a janela mostra o comando para instalar à mão o arquivo que já foi baixado. Mande a mensagem e a pasta de registros.

## 12. Memória da conversa maior e cache de 8 bits (novo na 0.3.1, pedido do Valkode)
1. Em **Modelos**, no Qwen3 8B, clique em **Memória da conversa**.
   - **Esperado:** a barra mostra, para cada tamanho, quantos GB vai usar da placa e se cabe com folga, apertado ou não cabe. Ligue **Guardar em 8 bits** e veja o número cair quase pela metade na parte da memória da conversa.
2. Arraste até **16.384 tokens**, com **8 bits** ligado, e clique em **Usar este tamanho**.
   - **Esperado na RX 580 (8 GB):** "Pronto: 16.384 tokens de memória da conversa, 8 bits". Em **Status**, a Memória da conversa mostra "16.384 tokens, 8 bits, atenção rápida".
   - Sem 8 bits, 16.384 não cabe na RX 580: o Ignis carrega o maior que cabe e diz qual foi.
3. Pelo terminal, confira o que o Valkode vai ler:
```bash
curl -s http://127.0.0.1:11470/v1/models
```
   - **Esperado:** no Qwen3 8B, `"contexto_carregado": 16384`, `"cache_kv": "q8_0"`, `"atencao_rapida": true`.
4. Velocidade nos dois modos: com o modelo em 16 bits e depois em 8 bits, mande a mesma pergunta e anote os tokens/s que aparecem em **Status**. Mande os dois números.
5. Abra um jogo e volte: com o tamanho **Automático**, o Ignis deixa 1 GB livre acima de 8.192 tokens.

## 13. Pedidos da Fornalha e da Erethea (novo na 0.4.0)
O que já foi provado sem placa está no ESTADO.md. Falta provar na placa de verdade:
1. **Imagem na RX 580 pelo Vulkan.** Em **Voz**, na linha **Imagem**, clique em **Preparar** (≈6,5 GB). Depois:
```bash
curl -s http://127.0.0.1:11470/v1/images/generations -H 'content-type: application/json' \
  -d '{"prompt":"um gato laranja dormindo num sofá azul","size":"1024x1024","seed":42}' -o imagem.json
python3 -c "import json,base64; open('gato.png','wb').write(base64.b64decode(json.load(open('imagem.json'))['data'][0]['b64_json']))"
```
   - **Esperado:** `gato.png` com o gato; em `imagem.json`, `"ignis": {"backend": "vulkan", "segundos": N}`. Anote os segundos. Se vier `"backend": "cpu"`, mande o **Copiar relatório** e a pasta de registros.
   - Teste também `"size":"512x512"` e veja se a memória de vídeo (Placa) volta depois do tempo de descarregar.
2. **Voz comercial (Chatterbox).** Na linha **Voz comercial**, clique em **Preparar** (≈860 MB). Depois:
```bash
curl -s http://127.0.0.1:11470/v1/audio/speech -H 'content-type: application/json' \
  -d '{"model":"chatterbox","input":"Olá! Esta é a voz comercial do Ignis.","language":"pt","response_format":"wav"}' -o comercial.wav
```
   - **Esperado:** `comercial.wav` falando em português, com sotaque aceitável. Diga se soa natural. Em **Voz**, a linha mostra "Na memória: placa (Vulkan)".
3. **Reservar a placa** (para o TRELLIS.2):
```bash
curl -s http://127.0.0.1:11470/motor/reservar -H 'content-type: application/json' -d '{"mb":6000,"minutos":2}'
```
   - **Esperado:** `"suficiente": true` e a memória de vídeo livre perto dos 8 GB (Placa). Um pedido de conversa nesse tempo recebe "A placa está reservada…". Depois de 2 min (ou `curl -X POST http://127.0.0.1:11470/motor/reservar/liberar`), a conversa volta a funcionar.
4. **Aceleradores:** `curl -s http://127.0.0.1:11470/motor/estado` → em `aceleradores`, na RX 580: `vulkan.existe: true`, `rocm.existe: false` (fora da lista da AMD), `cuda.existe: false`; em `vram`, total e livre da placa.
5. **Cérebro + embeddings juntos:** baixe o Qwen3 Embedding 0.6B. Converse com o Qwen3 8B e logo peça um embedding:
```bash
curl -s http://127.0.0.1:11470/v1/embeddings -H 'content-type: application/json' -d '{"input":"teste"}'
```
   - **Esperado:** em `/motor/estado`, `modelos_carregados` com os dois; a próxima conversa não recarrega o 8B (resposta rápida).
6. **Visão leve:** baixe o **Qwen3-VL 4B** no catálogo (filtro "Vê imagens") e mande uma foto pelo Valkode ou pelo formato `image_url`. **Esperado:** descreve a foto; cabe inteiro na placa.

## 14. Ignis embutido (novo na 0.5.0, pedido do OpenMesh)
O que já foi provado sem placa está no ESTADO.md. Falta provar no seu computador, com o Ignis instalado aberto ao mesmo tempo:
1. Baixe `ignis-cli-linux-x64.tar.gz` (ou `ignis-cli-windows-x64.zip`) da versão 0.5.0 e rode:
```bash
tar xzf ignis-cli-linux-x64.tar.gz
IGNIS_TOKEN=teste ./ignis-cli servir --embutido --pasta ~/ignis-embutido --porta 0
```
   - **Esperado:** uma linha `{"ignis":"pronto","porta":N,...}`. O Ignis instalado continua na porta dele (11470) e na bandeja; o embutido não aparece na bandeja nem no "abrir com o computador".
2. `curl -s -H 'Authorization: Bearer teste' http://127.0.0.1:N/motor/modelos/computador` → **Esperado:** os modelos do Ignis instalado com `"fonte": "ignis"`. Baixe pelo embutido um modelo que o instalado já tem: **não deve baixar de novo**.
3. Carregue um modelo grande no instalado e depois outro no embutido. **Esperado:** o segundo cabe no que sobrou da placa (camadas/contexto menores, ou processador), sem travar nenhum dos dois. Mande o `/motor/estado` dos dois (campo `ao_vivo`): a memória de vídeo livre deve bater com a do sistema e `processos` deve mostrar o uso de processador do llama-server enquanto ele responde.
4. Feche o terminal do embutido (Ctrl+C) e confira que nenhum `llama-server` dele ficou rodando e a memória de vídeo voltou.
