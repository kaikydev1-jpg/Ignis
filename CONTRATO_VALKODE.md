# Contrato Ignis ↔ Valkode (API local, versão 1)

É por aqui que o Valkode (ou qualquer outro programa) se liga ao Ignis.

## Onde fica
- Endereço: `http://127.0.0.1:<porta>` — **só no próprio computador**, nunca na rede.
- Porta padrão: **11470** (configurável na janela, seção Motor). Para descobrir
  a porta escolhida pela pessoa, leia `"porta"` em:
  - Linux: `~/.config/ignis/config.json`
  - Linux (Flatpak): `~/.var/app/io.github.kaikydev1jpg.Ignis/config/ignis/config.json`
  - Windows: `%APPDATA%\ignis\config.json`
- Sem senha (acesso local), a não ser no Ignis embutido aberto com `--token` (seção 7).
  Pedidos com cabeçalho `Host` diferente de
  `127.0.0.1`/`localhost`/`[::1]` são recusados (proteção contra DNS rebinding).
- Navegadores: só origens locais (`http://localhost:*`, `http://127.0.0.1:*`)
  ou do Tauri são aceitas; sites da internet recebem 403. Programas de desktop
  (Node, Rust, Python, Electron no processo principal) não mandam `Origin` e
  funcionam normalmente. Origem `null`/`file://` é recusada: no Electron, chame
  pelo processo principal. Para origens aceitas, o preflight aceita os
  cabeçalhos que o cliente pedir (ex.: `x-stainless-*` do cliente da OpenAI).

## 1. Saber se o motor serve: `GET /motor/versao`
```json
{
  "nome": "Ignis",
  "app": "0.1.0",
  "api": 1,
  "llama_cpp": { "versao": "b12271", "numero": 12271, "commit": "3e86ce2c2" },
  "motor_em_uso": { "variante": "linux-vulkan", "backend": "vulkan" }
}
```
Regra para o Valkode:
- `api` diferente da versão que o Valkode conhece → avisar "Ignis incompatível; atualize".
- `llama_cpp.numero` menor que o mínimo que o Valkode precisa → avisar
  "O motor do Ignis está desatualizado. Abra o Ignis → Motor → Procurar atualizações".
- Sem resposta → "O Ignis não está aberto" (sugerir abrir; ele fica perto do relógio).

## 2. API compatível com a OpenAI
Use qualquer cliente OpenAI com `base_url = http://127.0.0.1:11470/v1` e
qualquer `api_key` (é ignorada).

### `GET /v1/models`
```json
{ "object": "list", "data": [
  { "id": "qwen3-8b", "object": "model", "created": 1794370000, "owned_by": "ignis",
    "ignis": { "nome": "Qwen3 8B", "tamanho": 5027783488, "embeddings": false,
               "carregado": true, "contexto_max": 40960,
               "contexto_carregado": 16384, "contexto_possivel": 18432,
               "cache_kv": "q8_0", "atencao_rapida": true,
               "vram_livre_bytes": 1234567890, "contexto_pedido": 16384 } }
] }
```
- Campos de contexto (desde a 0.3.1, todos opcionais; a `api` continua 1):
  - `contexto_max`: máximo do treino do modelo (não é o que coube na placa);
  - `contexto_carregado`: o que o llama-server abriu de fato (`n_ctx`); `null` se o modelo não está carregado. **Use este para a janela da conversa.**
  - `contexto_possivel`: o maior que caberia na memória livre antes de carregar, com o cache em uso;
  - `cache_kv`: `"f16"` ou `"q8_0"`: o em uso no modelo carregado, ou o que será pedido nos outros;
  - `atencao_rapida`: atenção rápida (flash attention) ligada, lida do registro do llama-server (`null` se ele não disse);
  - `vram_livre_bytes`: memória livre depois de carregar (da placa, ou da RAM no processador), medida logo depois;
  - `contexto_pedido`: o contexto pedido para o modelo (`null` = automático).
- `id` é o que vai no campo `model`. Modelos do catálogo usam o id do catálogo
  (`qwen3-8b`), importados do Ollama usam `ollama/<nome:tag>`, arquivos usam
  `arquivo/<nome>`.
- `ignis.embeddings = true` → modelo só de embeddings (não conversa).
- **Uso comercial** (desde a 0.4.0, pedido da Fornalha), em cada modelo:
  `ignis.uso_comercial` = `"sim"` (licença permissiva: Apache 2.0, MIT, BSD...), `"nao"`
  (proíbe uso comercial: CC BY-NC, licenças "research"...) ou `"condicional"` (deixa, com
  condições: limite de usuários, lista de usos proibidos, compartilhar igual... **ou a licença
  não foi informada**); `ignis.licenca` (o nome como veio) e `ignis.uso_comercial_nota`
  (explicação curta). Os do catálogo foram conferidos a dedo; os baixados do Hugging Face são
  lidos pelo nome da licença do repositório. É uma leitura automática, não um parecer jurídico.

### `POST /v1/chat/completions` (com e sem streaming)
Corpo igual ao da OpenAI (`messages`, `max_tokens`, `temperature`, `stream`,
`tools`, etc.); o Ignis repassa ao llama-server oficial.
- `model`: id de `/v1/models`. Vazio/`"default"` → usa o modelo carregado, ou o
  padrão escolhido pela pessoa, ou o primeiro de conversa instalado.
- O primeiro pedido carrega o modelo (pode levar alguns segundos). Um modelo de
  conversa por vez: pedir outro espera as conversas em andamento terminarem e troca.
- **Conversa + embeddings juntos** (desde a 0.4.0): um modelo de embeddings fica carregado
  ao lado do de conversa quando os dois cabem; trocar o de conversa não tira o de embeddings.
  Se a placa não tiver espaço para o de conversa inteiro, o Ignis tira o de embeddings
  parado primeiro. Cada um descarrega sozinho quando fica parado. `GET /motor/estado` lista os
  dois em `modelos_carregados`.
- Streaming: `text/event-stream` com `data: {...}` e `data: [DONE]` no fim.
- A resposta traz o cabeçalho **`X-Ignis-Requisicao`** (número do pedido).
- O llama-server inclui `timings` (tokens/s) no fim; o Ignis mostra isso na janela.
- Campos extras do llama-server passam direto (o corpo é repassado como veio).
- Pedidos de até **256 MB** (fotos e áudio em base64).

### Saída em JSON com esquema (`response_format`)
Igual à OpenAI; o llama-server transforma o esquema numa gramática, então a resposta
**sempre** segue o esquema (com e sem streaming). Testado no CI com o llama-server oficial.
```json
{ "model": "qwen3-8b",
  "messages": [{"role": "user", "content": "Crie um roteiro curto com 2 cenas."}],
  "response_format": { "type": "json_schema", "json_schema": { "name": "roteiro", "strict": true,
    "schema": { "type": "object", "additionalProperties": false,
      "required": ["nome", "cenas"],
      "properties": {
        "nome":  { "type": "string" },
        "cenas": { "type": "array", "minItems": 1, "maxItems": 3, "items": { "type": "string" } } } } } } }
```
- `"response_format": {"type": "json_object"}` → qualquer JSON válido.
- Com modelos que pensam, desligue o pensamento (`"chat_template_kwargs": {"enable_thinking": false}`)
  para a resposta sair mais rápido; o JSON vem em `content`.
- Recursos de esquema que a gramática do llama.cpp não cobre (ex.: `pattern` muito complexo,
  `$ref` externo) são ignorados ou recusados com 400 pelo llama-server.

### Modelos que "pensam" (Qwen3 e outros)
O raciocínio vem separado: `message.reasoning_content` (streaming:
`delta.reasoning_content`) e a resposta em `content`. Para desligar o
pensamento (respostas rápidas, voz): `"chat_template_kwargs": {"enable_thinking": false}`.

### Ferramentas
`tools` no formato da OpenAI; a resposta traz `tool_calls` e
`finish_reason: "tool_calls"` (depende do modelo saber usar).

### Parar uma resposta
Duas formas (use a que for mais fácil):
1. **Fechar a conexão** do streaming — o motor para de gerar na hora.
2. `POST /motor/parar` com `{"id": "<X-Ignis-Requisicao>"}` — o streaming
   termina com `data: [DONE]`. Sem `id`, para todas as conversas.
   Pedido sem streaming parado responde **499** com código `parado`.

### `POST /v1/completions`
Repasse direto (útil para completar código com FIM, ex.: modelo
`qwen2.5-coder-1.5b`).

### Imagens e áudio
Modelos instalados com o arquivo de visão/áudio (`ignis.visao` em `/motor/modelos`)
aceitam mensagens no formato da OpenAI, repassadas ao llama-server com `--mmproj`:
- imagem: `{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,..."}}`;
- áudio (só modelos que entendem áudio): `{"type":"input_audio","input_audio":{"data":"<base64>","format":"wav"}}` (`wav` ou `mp3`).

### Voz e transcrição (desde a 0.3.0)
Precisam ser preparadas uma vez (janela → **Voz**, ou `POST /motor/audio/preparar`).
Sem preparar: `503` com `code: "audio_nao_preparado"`. Detalhes e exemplos em
[docs/IGNIS_PARA_AZURIA.md](docs/IGNIS_PARA_AZURIA.md).
- `POST /v1/audio/speech` — JSON `{"model"?, "input", "voice"?, "language"?, "response_format": "wav"|"pcm", "seed"?}` → `audio/wav` 24 kHz (sem formato, ou outro formato: WAV). O campo **`model`** escolhe a voz:
  - `"chatterbox"` (ou `"chatterbox-multilingual"`, `"voz-comercial"`): **Chatterbox Multilingual, licença MIT, pode ir para produto pago** (desde a 0.4.0, pedido da Fornalha). 23 idiomas pelo `language` (`"pt"`, `"Portuguese"`, `"en"`...; padrão português). Usa a voz do próprio modelo (sem clonagem pelo Ignis; `voice` é ignorado). O Ignis prepara o texto como o modelo espera (minúsculas, Unicode NFKD e a marca do idioma). Chinês e japonês ainda não recebem a conversão de escrita que o modelo pede e podem sair ruins. Preparar: `POST /motor/audio/preparar {"familias":["voz-comercial"]}`.
  - qualquer outro valor (ou nenhum): **OmniVoice, licença CC BY-NC 4.0 (só uso não comercial)**, com vozes clonadas.
- `GET/POST /v1/audio/voices`, `DELETE /v1/audio/voices/{nome}` — vozes clonadas `{"name", "ref_text", "wav_b64"}`, guardadas pelo Ignis.
  Desde a 0.5.0 o `GET` também diz a licença: cada voz traz `"model": "omnivoice"` e `uso_comercial`
  (as vozes clonadas só funcionam no OmniVoice), e `modelos` lista os modelos de voz:
  `{"id": "omnivoice"|"chatterbox", "nome", "licenca", "uso_comercial": "sim"|"nao", "clonagem"}`.
- `POST /v1/audio/transcriptions` e `/v1/audio/translations` — multipart igual à OpenAI (`file`, `language`, `response_format`: `json`/`text`/`srt`/`vtt`/`verbose_json`) (Whisper, MIT).
- Em `GET /v1/models` aparecem `omnivoice` (`"ignis": {"tipo": "voz"}`), `chatterbox` (`"ignis": {"tipo": "voz"}`), `whisper-1` (`"ignis": {"tipo": "transcricao"}`) e `z-image-turbo` (`"ignis": {"tipo": "imagem"}`) quando preparados, com `licenca` e `uso_comercial`.

### Geração de imagem (desde a 0.4.0, pedido da Fornalha)
`POST /v1/images/generations` no formato da OpenAI, com o **stable-diffusion.cpp** (`sd-server`)
e o **Z-Image Turbo (Apache 2.0, uso comercial permitido)**. Roda pelo **Vulkan** (AMD,
Intel e NVIDIA, sem CUDA nem ROCm, ex.: RX 580) ou no processador. Preparar uma vez:
`POST /motor/audio/preparar {"familias":["imagem"]}` (≈6,5 GB na placa de 7 GB ou mais;
versão menor do modelo nas placas menores e no processador).
```json
{ "prompt": "um gato laranja dormindo num sofá azul", "n": 1, "size": "1024x1024",
  "output_format": "png", "seed": 42, "steps": 8, "negative_prompt": "borrado" }
```
- Resposta: `{"created", "data": [{"b64_json": "..."}], "ignis": {"motor", "backend", "modelo", "segundos"}}`.
  Só `b64_json` (`"response_format": "url"` → 400: não há endereço, tudo fica no computador).
- `size`: `LARGURAxALTURA`, 64 a 2048, múltiplos de 16 (ou `"auto"`). Sem `size`: 1024x1024 na
  placa, 512x512 no processador. `n`: 1 a 4. `steps`: 1 a 50 (padrão 8, o Turbo foi feito para isso).
- `output_format`: `png` (padrão), `jpeg` ou `webp`; `output_compression` 0 a 100.
- Antes de gerar na placa, o Ignis tira da placa o modelo de conversa parado (avisa em `avisos`).
  Com a placa reservada (`/motor/reservar`), o pedido é recusado com 503 `placa_reservada`.

### `POST /v1/embeddings`
Só com modelo de embeddings (ex.: `qwen3-embedding-0.6b`). Sem `model` → usa o
modelo de embeddings instalado. Modelo de conversa → 400 explicando.

## 3. Erros
Sempre neste formato (compatível com a OpenAI, mais `erro` em português):
```json
{ "error": { "message": "…", "type": "…", "code": "…" }, "erro": "…" }
```
| HTTP | `code` | Quando | O que o Valkode deve fazer |
|---|---|---|---|
| 400 | `invalid_request_error`, `json_invalido` | pedido inválido, modelo do tipo errado | mostrar a mensagem |
| 403 | `acesso_negado`, `origem_negada` | pedido de fora do computador / site | — |
| 404 | `model_not_found` | modelo não instalado | listar `/v1/models` |
| 409 | `ocupado` | outro modelo respondendo há muito tempo / teste rodando | tentar de novo depois |
| 499 | `parado` | pedido parado pela pessoa | — |
| 500 | `motor_falhou`, `arquivo_sumiu` | nenhum motor conseguiu abrir o modelo | mostrar a mensagem (já diz o que fazer) |
| 502 | `motor_sem_resposta` | o motor caiu no meio | tentar de novo (o Ignis troca de motor sozinho) |
| 503 | `ignis_pausado` | pessoa pausou o Ignis | avisar "Ignis pausado" |
| 503 | `sem_motor` | Ignis ainda não foi preparado | pedir para abrir o Ignis e clicar em Preparar |
| 503 | `sem_modelo` | nenhum modelo instalado | pedir para baixar um modelo no Ignis |
| 503 | `placa_reservada` | a placa foi reservada por outro programa (`/motor/reservar`) | esperar a reserva acabar ou liberar |
| 401 | `token_invalido` | Ignis embutido aberto com `--token` e o pedido sem `Authorization: Bearer` certo (0.5.0) | mandar a senha |
| 403 | `licenca_nao_comercial` | `somente_uso_comercial` ligado e o modelo (de conversa, embeddings ou voz) tem licença que proíbe uso comercial (0.5.0) | escolher outro modelo (ex.: `"model": "chatterbox"` na voz) |

### Idioma das mensagens (desde a 0.6.0, pedido do OpenMesh)
O padrão é **português do Brasil**. Para receber em **inglês** os textos que o Ignis escreve
(`error.message`, `erro`, `fase_texto`, `avisos`, `motivo`, `dica`, `rotulo`, notas de licença,
descrições do catálogo e dos modelos de voz e imagem):
- **`X-Ignis-Idioma: en`** no pedido: só naquele pedido (`pt-BR` volta ao português);
- **`POST /motor/config {"idioma": "en"}`**: todos os pedidos (`"pt-BR"` volta; outro valor dá 400);
- **`ignis-cli servir --idioma en`** (ou a variável `IGNIS_IDIOMA`): vale mais que a configuração e também traduz a linha `{"ignis":"erro","mensagem"}`.

Ordem: cabeçalho, depois `--idioma`/`IGNIS_IDIOMA`, depois `idioma` da configuração.
`GET /motor/estado` diz o idioma em uso em `idioma` (`"pt-BR"` ou `"en"`). Os **códigos**
(`error.code`, `fase`, `encaixe`, `uso_comercial`...) e os nomes dos campos não mudam. Nunca
são traduzidas a resposta do modelo, a transcrição, nomes de modelos e vozes nem caminhos.
Só as rotas `/motor/*` e as respostas de erro passam pela tradução. Texto sem tradução
(ex.: mensagem nova numa versão futura) sai em português.

## 4. Rotas próprias (`/motor/*`)
Todas respondem JSON. `POST` aceita corpo JSON.

| Rota | O que faz |
|---|---|
| `GET /motor/estado` | Tudo de uma vez: `fase` (`parado`, `carregando`, `pronto`, `pausado`, `testando`, `preparando`), `fase_texto`, `placa`, `motor` em uso, `modelo` carregado (contexto, camadas na placa), `velocidade` (`leitura_tps`, `geracao_tps`), `porta`, `api.endereco`, `teste` (resultados do teste de velocidade), `precisa_preparar`, `tarefas` (downloads), `avisos`, `requisicoes_ativas` |
| `GET /motor/versao` | Versões (seção 1) |
| `GET /motor/estado` (desde a 0.5.0) | Também medidas **ao vivo** (no máximo a cada 2 s; o pedido espera a medida): `ao_vivo` = `{"quando", "vram_total_mb", "vram_livre_mb", "ram_total_mb", "ram_livre_mb", "nucleos", "cpu_motores_pct", "processos": [{"papel": "conversa"\|"embeddings"\|"voz"\|"transcricao"\|"voz-comercial"\|"imagem", "nome": "llama-server", "pid", "cpu_pct"}]}`. `cpu_pct` é % de **um núcleo** (100 = um núcleo inteiro; passa de 100 com vários); para % do computador, divida por `nucleos`. Um motor carregando no momento fica de fora da lista. `vram.livre_mb` e `ram.livre_mb` passam a ser os ao vivo (`vram.livre_mb_deteccao` guarda o da detecção). E `embutido`, `somente_uso_comercial` |
| `GET /motor/estado` (desde a 0.4.0) | Também: `aceleradores` (`cuda`, `rocm`, `vulkan`, `processador`, cada um com `existe` (a placa e o sistema têm), `disponivel` (o Ignis consegue usar), `motor_instalado`, `variante`, `motivo`, `dica`) e `em_uso`; `vram` (`placa`, `total_mb`, `livre_mb`); `reserva` (`{"ativa": false}` sem reserva); `modelos_carregados` (conversa e embeddings) |
| `POST /motor/reservar` `{"mb":12000, "minutos":15}` | Reserva a placa para outro programa (ex.: TRELLIS.2): para as conversas, tira da memória os modelos, a voz e a imagem, e não carrega nada até a reserva acabar (pedidos de modelo respondem 503 `placa_reservada`). Responde `{"ok", "reserva": {"ativa", "mb", "desde", "ate", "restante_seg"}, "descarregados", "vram_total_mb", "vram_livre_mb", "suficiente"}` (`suficiente`: a memória livre medida depois de descarregar chega aos `mb` pedidos; `null` sem `mb`). `minutos` padrão 15, máximo 240; `minutos: 0` libera. Pedir de novo troca a reserva |
| `GET /motor/reservar` | A reserva atual (`{"ativa": false}` sem reserva) |
| `POST /motor/reservar/liberar` (ou `DELETE /motor/reservar`) | Libera antes da hora |
| `GET /motor/modelos` | `instalados` (com `encaixe`: `placa`/`dividido`/`processador`/`nao-cabe`), `catalogo` (com `recomendado`, `rotulo`, licença, tamanho, `parcial` baixado) e `tarefas` |
| `POST /motor/modelos/baixar` `{"id":"qwen3-8b"}` | Baixa do catálogo (retoma se já houver parte) |
| `POST /motor/modelos/cancelar` `{"id":"qwen3-8b"}` | Cancela (a parte baixada fica guardada) |
| `POST /motor/modelos/remover` `{"id":"…"}` | Remove (apaga só arquivos da pasta do Ignis; do Ollama/arquivos próprios só tira da lista) |
| `GET /motor/modelos/ollama` | Modelos GGUF achados na pasta do Ollama |
| `GET /motor/modelos/computador` | Modelos GGUF que outros programas já baixaram: Ollama, Hugging Face (cache do `huggingface_hub`), LM Studio e, desde a 0.5.0, o **Ignis instalado** (`fonte: "ignis"`, quando este Ignis usa outra pasta, ex.: embutido) (`fonte`, `nome`, `caminho`, `tamanho`). Baixar do catálogo um modelo que já está em uma dessas pastas (mesmo SHA-256) usa o arquivo de lá, sem baixar de novo. Para usar: `POST /motor/modelos/importar` com `{"caminho"}` (ou `{"referencia"}` no Ollama) |
| `POST /motor/modelos/importar` `{"referencia":"llama3.2:3b","modo":"usar"\|"copiar"}` ou `{"caminho":"/x/m.gguf"}` | Importa do Ollama (nunca apaga nada lá) ou um arquivo |
| `POST /motor/carregar` (ou `/motor/modelos/carregar`) `{"modelo":"…", "contexto"?:16384, "cache_kv"?:"q8_0"}` | Carrega já. `contexto` e `cache_kv` ficam guardados para o modelo e valem quando ele recarrega (`"contexto": null` ou `0` = automático; `"cache_kv": "padrao"` = o geral). Pedido maior do que cabe não falha: carrega o maior que cabe. Responde `contexto_carregado`, `contexto_max`, `contexto_possivel`, `cache_kv`, `atencao_rapida`, `memoria_cache_bytes` |
| `GET /motor/modelos/memoria?id=…` | Para uma barra de "memória da conversa": `pontos[]` (cada `contexto` com `f16` e `q8_0`: `total_mb`, `cache_mb`, `situacao` = `folga`/`apertado`/`nao-cabe`), `memoria_total_mb`, `memoria_livre_mb`, `onde` (`placa`/`ram`), `automatico` (por cache), `pedido`, `carregado` |
| `POST /motor/modelos/descarregar` | Libera a placa |
| `POST /motor/modelos/padrao` `{"id":"…"}` | Modelo usado quando o pedido não diz qual |
| `POST /motor/parar` `{"id":"…"}` | Para uma conversa (ou todas) |
| `POST /motor/pausar` / `POST /motor/retomar` | Pausar descarrega e recusa pedidos até retomar |
| `POST /motor/preparar` | Baixa os motores da placa + modelo de teste e testa a velocidade |
| `POST /motor/testar` | Roda o teste de velocidade geral de novo (modelo pequeno) |
| `POST /motor/testar` `{"modelo":"qwen3-8b"}` | Mede todos os motores **com este modelo** (camadas e contexto como no uso real). O mais rápido passa a ser usado para ele |
| `POST /motor/detectar` | Detecta a placa de novo |
| `GET /motor/motores` | Candidatos (disponível/instalado/motivo/dica), ordem de uso, motor forçado |
| `POST /motor/motores/forcar` `{"variante":"linux-vulkan"}` ou `{"variante":null}` | Força um motor (ou volta ao automático) |
| `GET /motor/audio` | Voz, transcrição, voz comercial e imagem (chaves `voz`, `transcricao`, `voz-comercial`, `imagem`): `preparado`, `falta_baixar`, `modelo` (com `licenca` e `uso_comercial`), `motores`, `rodando`; e `vozes` |
| `POST /motor/audio/preparar` `{"familias":["voz","transcricao","voz-comercial","imagem"]}` | Baixa os motores (Vulkan e processador) e o modelo de cada família. Sem `familias`: voz e transcrição (com `somente_uso_comercial`: voz comercial e transcrição; pedir `"voz"` nesse modo dá 403 `licenca_nao_comercial`) |
| `POST /motor/audio/descarregar` | Tira a voz, a transcrição, a voz comercial e a imagem da memória |
| `POST /motor/audio/teste` `{"texto"?, "voz"?}` | Gera uma fala de teste: `{"wav_b64", "segundos", "motor", "modelo"}` |
| `GET /motor/config` / `POST /motor/config` | Configurações (`porta`, `descarregar_apos_min`, `contexto_preferido`, `abrir_com_computador`, `procurar_atualizacoes` (aviso de versão nova uma vez por dia, ligado por padrão; o nome antigo `procurar_atualizacoes_sozinho` ainda é aceito), `contexto_automatico` (padrão `true`), `cache_kv` (`"f16"` padrão ou `"q8_0"`), `llama_server_proprio`, `modelo_padrao`, `botoes_janela`: `auto`/`windows`/`gnome`/`kde`/`mac`/`matsu`, `idioma` (0.6.0, `"pt-BR"` padrão ou `"en"`: idioma das mensagens), `somente_uso_comercial` (0.5.0, padrão `false`): recusa com 403 `licenca_nao_comercial` modelos cuja licença proíbe uso comercial (`uso_comercial: "nao"`); `"condicional"` passa) |
| `GET /motor/atualizacoes`, `POST /motor/atualizacoes/procurar`, `POST /motor/atualizacoes/aplicar` `{"item":"app"\|"motor"\|"catalogo"}` | Atualizações (nunca no meio de uma conversa). `"app"` baixa a versão nova do Ignis para o tipo de instalação (`instalacao` em `/motor/estado`), confere o SHA-256, fecha, instala e abre de novo |
| `GET /motor/hf/buscar?q=qwen3` | Busca qualquer modelo GGUF no Hugging Face (`repo`, `downloads`, `licenca`, `pede_aceite`, `multimodal`) |
| `GET /motor/hf/repo?repo=dono/nome` | Versões (quantizações) de um repositório, com tamanho, partes, arquivo de visão/áudio (`mmproj`) e uma estimativa de "cabe na placa" |
| `POST /motor/hf/info` `{"repo","revisao","arquivo"}` | Lê o cabeçalho do arquivo pela internet (sem baixar tudo) e diz exatamente se cabe |
| `POST /motor/hf/baixar` `{"repo","arquivo","mmproj":null}` | Baixa qualquer modelo (todas as partes, com o `mmproj` se pedido); o id instalado fica `hf/<dono>/<nome>/<arquivo>` |
| `GET /motor/hf/conta` / `POST /motor/hf/conta` `{"token":"hf_..."}` | Conta da pessoa no Hugging Face (só para modelos que pedem aceite dos termos). O token fica só no computador e só vai ao huggingface.co; `{"token":""}` desconecta |
| `GET /motor/relatorio` | Diagnóstico completo (detecção, candidatos, teste) |
| `GET /motor/registro` | Últimas linhas do registro do llama-server |

### Contexto, cache de 8 bits e atenção rápida (desde a 0.3.1)
- **Contexto automático (padrão):** o maior que cabe na memória livre, entre 8.192 e 32.768 tokens (nunca acima do treino do modelo). Acima de 8.192 o Ignis deixa 1 GB livre para jogos e outros programas; até 8.192, só a folga de sempre. Quanto mais forte a placa, maior o contexto.
- **Contexto pedido** (`POST /motor/carregar {"contexto"}` ou `contexto_automatico: false` + `contexto_preferido` na configuração): o Ignis tenta esse; se não couber, usa o maior que cabe e informa em `contexto_carregado`.
- **Cache de 8 bits** (`"cache_kv": "q8_0"`, por modelo ou geral na configuração): `-ctk q8_0 -ctv q8_0` no llama-server. Ocupa 53% do de 16 bits. O llama.cpp liga a atenção rápida junto (o cache V em 8 bits exige). Se o motor recusar, o Ignis sobe com 16 bits no mesmo motor e avisa em `avisos` ("não aceitou o cache de 8 bits"); nesta sessão não tenta de novo nesse motor.
- **Atenção rápida:** fica no automático do llama.cpp (liga onde funciona, desliga onde a placa não suporta). Se o motor quebrar ao subir com erro de atenção rápida, o Ignis tenta de novo com `-fa off` e avisa. O estado real vem em `atencao_rapida`.
- **Começo da conversa reaproveitado:** o llama-server reaproveita o começo igual entre pedidos (`timings.cache_n` na resposta mostra quantos tokens vieram do cache). Um pedido por vez (`-np 1`).

### Como o Ignis escolhe o motor de cada modelo
1. Motor escolhido à mão vem primeiro; motor que falhou nesta sessão, por último.
2. Se o modelo já foi medido em dois ou mais motores (uso real com 16+ tokens, ou `POST /motor/testar {"modelo"}`), vale o mais rápido medido.
3. Modelo do tamanho do modelo do teste (até 2x): vale o teste de velocidade geral.
4. Modelo maior: a placa vem primeiro se pelo menos metade das camadas couber nela; senão, o processador.

`GET /motor/estado` mostra o motivo em `modelo.motivo_motor` e o tempo do último carregamento, etapa por etapa, em `ultimo_carregamento` (`segundos_total`, `segundos_deteccao`, `tentativas[]` com motor, segundos, camadas na placa, contexto e erro). `GET /motor/modelos` traz em cada instalado `velocidades` (tokens/s por motor, do mais rápido ao mais lento).

Antes de baixar um modelo do catálogo, o Ignis procura o mesmo arquivo (mesmo SHA-256) já baixado pelo Ollama ou pelo Hugging Face e usa de lá, sem baixar de novo (origem `no-computador`, ou um link físico na pasta do Ignis).

## 5. Exemplos
```bash
curl http://127.0.0.1:11470/motor/versao
```
```bash
curl http://127.0.0.1:11470/v1/chat/completions -H 'content-type: application/json' -d '{"model":"qwen3-8b","stream":true,"messages":[{"role":"user","content":"Olá!"}]}'
```
```python
from openai import OpenAI
c = OpenAI(base_url="http://127.0.0.1:11470/v1", api_key="ignis")
r = c.chat.completions.create(model="qwen3-8b", messages=[{"role": "user", "content": "Olá!"}])
print(r.choices[0].message.content)
```
```js
const r = await fetch("http://127.0.0.1:11470/v1/chat/completions", {
  method: "POST", headers: { "content-type": "application/json" },
  body: JSON.stringify({ model: "qwen3-8b", stream: true, messages: [{ role: "user", content: "Olá!" }] }),
});
const id = r.headers.get("x-ignis-requisicao"); // para POST /motor/parar
```

## 6. Compatibilidade
- Mudanças que **quebram** o contrato sobem `api` (1 → 2). Campos novos podem
  aparecer a qualquer momento: ignore o que não conhecer.
- `llama_cpp.numero` sobe quando o motor é atualizado (atualização aceita pela pessoa).

## 7. Ignis embutido em outro programa (desde a 0.5.0, pedido do OpenMesh)
Para um programa (ex.: OpenMesh Desktop) levar o Ignis por dentro, sem janela nem bandeja,
rodando o `ignis-cli` como processo filho. Cada versão oficial traz o `ignis-cli` sozinho:
`ignis-cli-linux-x64.tar.gz` (o binário; feito no Ubuntu 22.04, roda em distros com glibc 2.35 ou
mais nova) e `ignis-cli-windows-x64.zip` (`ignis-cli.exe` + pasta `vcrt` com as DLLs do Visual C++
que os motores precisam; mantenha a pasta ao lado do `.exe`). As somas estão no `SHA256SUMS.txt`
da mesma versão.
```
ignis-cli servir --embutido --pasta <dir> --porta 0 [--pai <pid>] [--token <segredo>] [--idioma en]
```
| Opção | O que faz |
|---|---|
| `--pasta <dir>` | Pasta de dados própria (`<dir>/config` e `<dir>/dados`), igual à variável `IGNIS_HOME`. Obrigatória com `--embutido` |
| `--porta <n>` | Porta da API, que vale mais que a do `config.json`. **`--porta 0`**: o sistema escolhe uma livre. Porta ocupada → linha `{"ignis":"erro","mensagem":"…"}` e sai com código 1 |
| `--embutido` | Sem atualizador próprio (não procura versão nova; `POST /motor/atualizacoes/aplicar {"item":"app"}` → 400; quem atualiza é o programa que abriu, trocando o binário), sem "abrir com o computador" (não grava no login), não mexe no `config.json` do Ignis instalado (usa a `--pasta`). O `ignis-cli` nunca teve bandeja nem janela. **Sai quando o stdin fecha**: o pai precisa abrir o Ignis com o stdin num pipe e deixá-lo aberto |
| `--pai <pid>` | Sai quando esse processo some (confere a cada 1 s) |
| `--idioma <pt-BR\|en>` | Idioma das mensagens (0.6.0; seção 3, "Idioma das mensagens"). Também pela variável `IGNIS_IDIOMA` |
| `--token <segredo>` | Exige `Authorization: Bearer <segredo>` em **todas** as rotas (sem ele: 401 `token_invalido`; o preflight `OPTIONS` do navegador passa). Prefira a variável **`IGNIS_TOKEN`**: a linha de comando de um processo é visível para outros programas do computador |

Quando a API fica pronta, o Ignis imprime **uma linha JSON no stdout** (o registro vai todo para o stderr):
```json
{"ignis":"pronto","porta":51234,"api":1,"versao":"0.5.0","pid":4321,"endereco":"http://127.0.0.1:51234/v1","token":true}
```
Ao sair (stdin fechado, pai sumiu, Ctrl+C ou SIGTERM), o Ignis para as conversas e fecha os
motores (llama-server, tts-server, whisper-server, sd-server), liberando a placa. Se o próprio
`ignis-cli` for morto à força, os motores morrem junto (Linux: `PR_SET_PDEATHSIG`; Windows: job object).

**Modelos do Ignis instalado:** se a pessoa também tem o Ignis instalado normalmente (pacote ou
Flatpak), o embutido enxerga os modelos dele pelo `modelos.json` (`fonte: "ignis"` em
`/motor/modelos/computador`) e, ao baixar do catálogo um modelo que já está lá (mesmo SHA-256),
usa o arquivo de lá (link físico quando dá, senão lê no lugar). Nada é apagado nem mudado na pasta
do Ignis instalado.

**Dois Ignis ao mesmo tempo (o instalado e o embutido):**
- **Porta:** cada um tem a sua (o instalado usa a do `config.json`, padrão 11470; o embutido, a de `--porta`; com `--porta 0` nunca colidem).
- **Memória da placa:** cada carregamento mede a VRAM livre **na hora** (detecção nova antes de carregar), então o que o outro Ignis já ocupa conta como usado, e o contexto e as camadas na placa se ajustam ao que sobra. Se a placa não informar a memória livre (alguns drivers no Flatpak), o Ignis usa a total, e aí os dois podem passar do limite: o llama-server falha ao subir e o Ignis cai para o próximo motor (processador).
- O que um já carregou não é avisado ao outro: se o instalado carregar depois, ele também mede o que sobrou. Para garantir a placa inteira, use `POST /motor/reservar` no outro.
