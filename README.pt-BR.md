# Clancy N. — guia em português

**Clancy N.** é um fork focado em UX, estabilidade e desempenho baseado no **Clancy `v3.1.20`** (licença GPL-3.0-or-later). Ele roda o jogo de Xbox Series nativamente no Windows, usando a **sua própria cópia** do jogo.

> 🇺🇸 [Read in English](README.md)

> **Downloads:** [github.com/naitangs/clancy-larp/releases/latest](https://github.com/naitangs/clancy-larp/releases/latest) · **Discord (projeto original):** [discord.gg/CTUvmvEMRu](https://discord.gg/CTUvmvEMRu) · Apoie o projeto original: [livepix.gg/ka1qux](https://livepix.gg/ka1qux).

<p align="center">
  <img src="docs/images/launcher-pt-1.png" width="49%" alt="Clancy N. Launcher: Início">
  <img src="docs/images/launcher-pt-2.png" width="49%" alt="Clancy N. Launcher: Gráficos">
</p>
<p align="center">
  <img src="docs/images/launcher-pt-3.png" width="49%" alt="Clancy N. Launcher: Controles">
  <img src="docs/images/launcher-pt-4.png" width="49%" alt="Clancy N. Launcher: Desempenho">
</p>

## Melhorias exclusivas do Clancy N. (vs Clancy 3.1.20 original)

- **Novo Launcher Clancy N. (`v3.1.24`):** barra de título unificada sem borda nativa do Windows (botões próprios **Minimizar / Maximizar-Restaurar / Fechar**, arrastar pela barra, duplo clique para maximizar e redimensionamento de 6 px nas bordas), visual em ardósia e carmesim com skyline vetorial, barra superior compacta (Busca `Ctrl+K`, `Alteradas (N)` com botão **Copiar lista**, contador de tempo jogado, status de versão/atualização com indicador **Base Clancy `v3.1.20`** no Início, Configurações e tooltip do cabeçalho, e seletor de idioma), barra inferior com **8 abas** + botão **JOGAR** em destaque, layout centralizado responsivo (até 960 px) em tela cheia/maximizado, modal de verificações na tela inicial e sub-abas **Configurações → Jogo / Este launcher** reunindo **Configurações recomendadas**, **Console**, **Motor**, **Idioma dos menus**, **Ícones dos botões** e **Pular o vídeo de abertura**.
- **Base atualizada para `v3.1.20`:** Ray Regeneration não para mais o jogo a cada draw, mais espaço para listas de arquivos (`engine::object_room`), separação de saves entre dois PCs (`system::saves`) e controle aprimorado de vida útil de recursos na GPU (`hooks::may_need`).
- **Base atualizada para `v3.1.19`:** ray tracing por hardware, software ou desligado, correções de shaders Radeon para evitar falhas do driver, mais folga de memória em placas de 8 GB, telemetria aprimorada de esperas (`engine::waits`) e cópias de staging (`render::carry`), e desenho de teclado e mouse no launcher.
- **Gerenciador de Mods Avançado (Pastas Isoladas, Local, Link, `.luau`, Log de Falhas e Atualizações ao Vivo):**
  - **Seleção inteligente para Windows e log de falhas (`logs/mod-install.log`):** prioriza pacotes `.zip` de Windows/Clancy sobre arquivos mais curtos de Linux/macOS/código-fonte (corrigindo mods multiplataforma como o `brians-boatworks-marina`), identifica pacotes somente `.so`/`.dylib` e grava um relatório detalhado e sem caminhos pessoais em `logs/mod-install.log` com botão **Abrir log** nos erros para facilitar o reporte de mods ainda não suportados.
  - **Pastas isoladas por mod (`mods\packages\<id>\`):** novos mods DLL/ASI são instalados em uma subpasta própria independente da versão (`mods\packages\<id>\`), mantendo `mods\` organizada e evitando pastas duplicadas em atualizações. Tanto `clancy.exe` quanto `clancy-native.exe` leem `mods\` e apenas 1 nível de `mods\packages\<id>\` (com `LOAD_WITH_ALTERED_SEARCH_PATH` e escopo isolado para hosts de plugin) sem tocar DLLs auxiliares internas de `vise\` ou `vicex\`.
  - **Botão "Organizar em pastas":** migra com segurança os mods gerenciados que ainda estão soltos na raiz de `mods\` para `mods\packages\<id>\`, levando junto pastas companheiras, saves em tempo de execução, logs, configurações e estado `.off` — preservando mods manuais soltos sem vínculo para não quebrar arquivos `.ini` compartilhados.
  - **Suporte a mods de script VISE (`.luau`):** **Importar mod local** e **Importar por link** agora reconhecem pacotes `.luau` (sem `.asi`/`.dll`) e os instalam com seus recursos em `mods\vise\scripts\`, avisando quando o VISE ainda não está instalado.
  - **Importar mod local (`.zip`/`.dll`/`.asi`/`.luau`):** analisa o pacote antes de copiar, suporta mods grandes de até 20.000 arquivos / 1 GiB (extração em blocos via `tar.exe`), preserva `.ini` e saves companheiros, mantém estado `.off`, remove arquivos obsoletos ao atualizar e bloqueia executáveis/scripts/proxies/symlinks.
  - **Importar por link (`GitHub` e `Forgejo`/`Gitea`):** cole um link de repositório (ex.: `https://git.gtahub.st/seven/homestead` ou `dono/repo`) para buscar a última release, conferir o SHA-256 (`SHA256SUMS.txt` ou digest da release), instalar e já deixar vinculado para futuras atualizações.
  - **Vínculo de repositório e catálogo automático:** vincule ou edite o link de repositório de qualquer mod manual/local; mods importados que existem no catálogo online são vinculados automaticamente.
  - **Detecção de versão e verificação ao vivo:** lê `FileVersion` PE e `MANIFEST.txt`/`VERSION` da pasta companheira, consulta `/releases/latest` no GitHub e em servidores Forgejo/Gitea (sem piscar cartões do catálogo como "Vinculado"), nunca oferece downgrade e atualiza mods curados fora do VISE além da tag antiga com validação SHA-256.
- **Tempo jogado, histórico por sessão e Parar compilação:** compartilha `data\<title_id>\playtime.txt` e `playtime-sessions.txt` (até 200 sessões) com `LockFileEx` exclusivo e gravação atômica; **não conta compilação de shaders/pipelines nem benchmarks como tempo jogado**. Inclui botão dedicado **Parar compilação** na barra inferior e na aba **Desempenho** para interromper sem abrir o jogo.
- **Estilos visuais de controle multiplataforma:** grade visual no Launcher para **Automático**, **Xbox Series X|S**, **Xbox 360**, **PS5**, **PS4**, **Nintendo Switch**, **Steam Deck** e **Teclado/Mouse**, com troca ao vivo do diagrama `platform.ttpf` no jogo e alias `ps5` no motor Native.
- **Backup automático pré-atualização e restauração offline (rollback):** salva binários, `launcher.ini` e `data\<title>\*.ini` em `backups\previous-version\` antes de atualizar (preservando saves e cache de shaders) e permite restaurar com um clique em **Configurações**.
- **Pré-aquecimento de shaders na GPU antes do jogo (Native):** opção no Launcher (`CLANCY_NATIVE_PRELOAD_WAIT`) para compilar pipelines conhecidos antes de entrar na partida e ampliação do limite de pré-carga em PCs com 32 GB RAM.
- **Base atualizada para `v3.1.18`:** incorpora `8.192` pipelines mantidos com 14+ GB de RAM, avisos de desempenho e cards no topo da tela, água no relógio real, redução de 15% nos shaders RX 6000/7000, fios de postes inteiros (incluindo RX 7000), retry de pipelines recusados pelo driver, liberação assíncrona de memória de vídeo, gatilhos de impulso Xbox, limite de FPS em segundo plano, modo foto aprimorado, estabilidade para veículos/objetos/cruzamentos e áudio com fallback estéreo.
- **Novas melhorias adaptadas na `3.1.18`:** pilha de `64 MiB` para threads compiladoras de pipelines (`CLANCY_WORKER_STACK_MB`), proteção contra orçamento DXGI zerado, desativação automática de `async_compute_enabled` em fila única, proteção do Ray Reconstruction contra texturas em liberação/repouso, mapa `by_object` particionado em 32 shards alinhados à linha de cache, omissão de cópias redundantes em sobrescrita total de profundidade (`CLANCY_NATIVE_RENDER_HAND_ALL`), chunks de staging compartilhados e alocados fora do lock nas cópias sem Resizable BAR (`CLANCY_NATIVE_COPY_ROOM_SHARED`), rastreamento de quedas de áudio por dispositivo de saída e despertar do modo ocioso ao mover o cursor livre.
- **Otimizações de VRAM, PCIe e upload (Native):** reserva de VRAM escalonada abaixo de 12 GiB (`MIN_RESERVE = 384 MiB`), TTL dividido no `HostCache` (`90 s` não-residente / `30 s` duplicata residente), `sync_copy_wc_nofence` com `_mm_mfence()` em lote no lasting pool, watermarks de upload heap em `64 MiB` com alocação fora do lock `self.backing`, guarda de residência em 8 GB e clamp de mips SRV.
- **Renderização, CPU e qualidade visual:** Hardware VRS, `rows_asked`, clamp de radiância negativa e sparkles de reflexo no FSR/XeSS, ritmo XeSS/XeLL, pool buddy de constantes, descarte lock-free de upscalers, async compute lending, governador de LOD, volumes enxutos em AMD, prioridade em primeiro plano para texturas, filtro de eventos de áudio, proteções contra falhas do título e divisão de leme/rolagem em aeronaves.
- **Atualizações pelo fork:** `Clancy Launcher.exe` verifica e baixa releases `Clancy-N-<versão>.zip` diretamente em `naitangs/clancy-larp`.

> [!IMPORTANT]
> **Placa NVIDIA (GeForce RTX): um passo obrigatório, uma vez só.** Na pasta
> do Clancy, clique com o botão direito em **`nvidia-shader-heap.cmd`** >
> **Executar como administrador**. Sem isso o driver da NVIDIA reserva só 512 MB
> para os shaders do jogo, e o jogo **fecha depois de um tempo com "Device Lost" /
> `0x887A0005`** ("O GPU não responderá a mais comandos"). Leva um segundo e só
> mexe na configuração do `clancy.exe`. Detalhes no
> [Passo 4](#passo-4---só-placas-nvidia-aumente-o-espaço-de-shaders-do-driver).

## Instalar e jogar

Nada de programar nem compilar: uns 10 minutos seus, mais uma espera maior na
primeira vez que o jogo abre.

**Antes de começar, você precisa de:**
- Windows 10 ou 11 (64 bits) e uma placa de vídeo **DirectX 12 Ultimate** com 8 GB ou mais: AMD RX 6000 ou mais nova, NVIDIA RTX 20 ou mais nova, ou Intel Arc (as Arc A750 e A770 não abrem com o driver 32.0.101.9261: ele não informa um recurso de shader que o jogo exige, `SV_Barycentrics`). Placas NVIDIA GeForce GTX (todas, inclusive as GTX 16) não são suportadas. Placas mais antigas (RX 400/500/5000) não rodam o jogo: ele usa mesh shaders e ray tracing.
- **A sua cópia do jogo**: a pasta que tem o `game_scarlett_master.exe` dentro.
- Uns 3 GB livres no disco onde você colocar o Clancy (ele guarda ali o cache
  de shaders).

### Passo 1 - Baixe o Clancy N.

Abra a página de [Releases](https://github.com/naitangs/clancy-larp/releases/latest)
e baixe o arquivo **`Clancy-N-<versão>.zip`** (em *Assets*).

### Passo 2 - Extraia

Clique com o botão direito no zip > **Extrair tudo...** e escolha uma pasta só
para ele, por exemplo **`D:\Clancy`**.

> Evite `Arquivos de Programas` e não abra direto de dentro do zip: o Clancy
> grava os saves, os ajustes e o cache ao lado dele, então precisa de uma pasta
> normal.

### Passo 3 - Abra o Clancy Launcher e deixe ele baixar o DirectX e o FSR

Dentro da pasta, dê dois cliques em **`Clancy Launcher.exe`**. Na primeira vez
ele pergunta se pode baixar estes arquivos direto de quem os fez, e confere se
cada arquivo é o original (pela assinatura digital e pela impressão digital do
arquivo):

| O quê | De onde | Precisa? |
|---|---|---|
| DirectX 12 Agility SDK | Microsoft (nuget.org) | **Sim** |
| AMD FSR (imagem mais nítida) | AMD (GitHub) | Recomendado |
| NVIDIA DLSS (só placas NVIDIA RTX; nas outras é pulado) | NVIDIA (GitHub) | Recomendado em RTX |
| Intel XeSS (geração de quadros, qualquer placa) | Intel (GitHub) | Opcional |

Responda **Sim**: o download roda dentro da janela, que avisa quando terminar
(uns 195 MB, 315 MB numa placa NVIDIA, uma vez só). Os botões **Baixar** de **Início > Status** baixam de
novo um arquivo de cada vez.

### Passo 4 - Só placas NVIDIA: aumente o espaço de shaders do driver

> [!WARNING]
> **Não pule este passo numa placa NVIDIA.** É uma causa comum de crash na
> NVIDIA ("Device Lost", `0x887A0005`, "O GPU não responderá a mais comandos").

1. Abra a pasta do Clancy.
2. Clique com o botão direito em **`nvidia-shader-heap.cmd`** > **Executar como
   administrador**, e responda **Sim** na pergunta do Windows.
3. A janela mostra a nova configuração do driver (2048 MiB); aperte qualquer tecla para fechar.

Ele aumenta o espaço de shaders do driver da NVIDIA para o `clancy.exe` de 512 MB
para 2048 MB (só para o `clancy.exe`; os outros jogos não mudam). É feito uma vez;
faça de novo se o jogo voltar a fechar com "Device Lost" depois de atualizar o
driver. O script e o lembrete do launcher ao abrir cobrem o `clancy.exe`
(Motor Normal, clássico). No Motor Nativo (padrão desde a `v3.0`), ajuste no
menu do jogo: `F1` > *Memória* > *Heap de shaders da NVIDIA*.

Placas AMD e Intel pulam este passo.

### Passo 5 - Escolha o jogo

Na janela do Clancy Launcher (`Clancy Launcher.exe`; o `Clancy.cmd` também a
abre):

1. Na página **Início**, clique em **Procurar...** e escolha a pasta da sua
   cópia do jogo (a que tem o `game_scarlett_master.exe`).
2. Abra o **Status**, na mesma página: todas as linhas devem ficar com a
   **bolinha verde**. Se alguma ficar vermelha, o botão **Baixar** ao lado
   instala o que falta. Uma placa de vídeo que não consegue rodar o jogo (sem
   mesh shaders) também aparece ali.
3. O idioma da janela fica em **Configurações** (a engrenagem no pé da barra
   lateral, ao lado do Discord), em *Idioma do launcher*.

### Passo 6 - Jogue

Aperte o botão grande **JOGAR**.

**A primeira vez demora** (de 10 a 30 minutos): o Clancy prepara todos os
shaders do jogo para a sua placa de vídeo. Um contador no topo da janela do
jogo mostra o progresso, e o jogo espera na primeira tela até chegar a 100%.
**Isso só acontece uma vez**: da próxima vez o jogo abre em segundos.

### Se o Windows mostrar um aviso azul

Na primeira vez pode aparecer *"O Windows protegeu o computador"*, porque o
Clancy é um projeto gratuito, sem certificado de assinatura pago. Clique em
**Mais informações** > **Executar assim mesmo**. Tudo no zip é compilado a
partir do código deste repositório.

## O que é o clancy.exe?

O `clancy.exe` (dentro de `bin\`) é o Clancy do **Motor Normal (clássico)**: o
programa que carrega o executável do jogo e o roda, respondendo às chamadas que
o jogo faz ao sistema do Xbox e transformando os gráficos dele em DirectX 12.
**Você não precisa abri-lo**: o `Clancy Launcher.exe` é o launcher. Se você der
dois cliques nele, ele só mostra a ajuda de linha de comando e fecha.

Desde a `v3.0`, o botão **JOGAR** usa por padrão o **Motor Nativo**:
`bin\native\clancy-game.exe`, preparado a partir dos arquivos da sua cópia do
jogo pelo `clancy-native.exe setup` (com `clancy_native.dll` e `render.pack`).
O **Motor Normal (clássico)** (`bin\clancy.exe`) continua disponível na página
*Início* do launcher e é usado como alternativa automática quando o Motor
Nativo não consegue rodar.

## Bom saber

- **Configurações recomendadas** (página Início): o launcher lê a memória da
  placa de vídeo, a tela, a RAM e o processador e sugere a resolução, o modo
  do upscaler, o limite de FPS, o detalhe das texturas e a densidade de
  pedestres e de tráfego; nada muda se você não aceitar. Uma pasta nova
  pergunta uma vez, na primeira abertura. Em **Gráficos > Perfil** dá para
  ajustar a imagem toda de uma vez (*Leve*, *Equilibrado*, *Alto*), vendo
  antes tudo o que muda.
- **O launcher** tem sete páginas na barra lateral, e as **Configurações** na
  engrenagem ao pé dela: **Início** (pasta do jogo, sugestão, status),
  **Gráficos** (perfis e, em sub-abas: imagem e janela; upscaler, versões do
  FSR e do DLSS, geração de quadros e o OptiScaler; qualidade, com texturas,
  distâncias, densidade de pedestres e de tráfego; e as opções gráficas do
  próprio jogo, que é melhor deixar no padrão), **Desempenho** (cache de
  shaders, pipelines, processador e diagnóstico), **Controles** (entrada,
  mouse, controle e o editor de teclas), **Saves** (pasta, backups, saves de
  outro console e o clima), **Mods** (teclado e mouse nativos, opcionais, as
  pastas de mods e a loja offline) e **Suporte** (último crash com o que
  tentar, logs, verificação de memória, tempo-limite da GPU, áudio e
  variáveis extras). Em **Configurações**: atualizações, idioma e exportar ou
  importar os ajustes.
- **F10** (ou **F1**) no jogo abre o menu do Clancy (imagem, controles, limite
  de FPS, SDR/HDR); no Motor Nativo, **F3** mostra/oculta o painel de desempenho
  e **F9** alterna o tamanho (desligado, compacto ou completo). No Motor Normal
  (clássico), **F10** e **F9**.
- **F6** solta e recaptura o mouse; **[** e **]** mudam a sensibilidade;
  **F7** liga e desliga a primeira pessoa.
- No F10, o upscaler e o modo dele (nativo, qualidade, desempenho...) valem
  na hora. A troca entre DLSS, FSR e DittoSR não refaz nada do jogo; o modo e
  a troca para o upscaler do próprio jogo ou a saída dele (desligado) usam o
  reinício de quadros do jogo, que o Clancy só pede com o jogo em andamento
  (fora da tela de carregamento) e estável, e o passo que derrubava o jogo é
  pulado quando falta o que ele lê. `CLANCY_UPSCALER_LIVE=upscalers` deixa o
  modo e o desligado para a próxima abertura; `0`, toda troca de upscaler.
- As **opções gráficas do próprio jogo** no F10 (iluminação global, reflexos,
  espelhos...) ainda estão em teste: trocá-las com o jogo rodando pode
  estragar a imagem ou derrubar o FPS. Depois de mudar uma delas, reinicie o
  jogo.
- **F9** mostra, além do FPS (com geração de quadros, os quadros mostrados em
  destaque e o FPS do próprio jogo pequeno ao lado): a resolução em que o
  jogo desenha, a de saída, o upscaler ativo e a RAM do jogo e do PC; o
  painel completo mostra também o
  uso e o clock da CPU e da placa de vídeo, a temperatura, a ventoinha e o
  consumo da placa (o que o driver informar) e a memória de vídeo.
- Os seus saves ficam na pasta do Clancy (`data\`). **Atualizações:** o
  launcher procura uma versão nova ao abrir; em *Configurações > Atualizações*
  ele baixa, confere o SHA-256 e instala por cima da pasta (saves,
  configurações, cache e DLLs ficam). As versões são numeradas (`v1.1.0`,
  ...); a sua aparece no topo da janela e no arquivo `VERSION`. (Quem tem a
  primeira, v1.0.0, extrai o zip novo por cima da pasta uma vez.)

## Desempenho: o que esta versão muda

Cada mudança abaixo tem uma variável `CLANCY_*`, para poder ser desligada numa
comparação. Nenhuma muda a imagem. Medido num Intel Core i5-13600KF com AMD
Radeon RX 7800 XT e 32 GB, nos dois primeiros minutos no mundo, duas execuções
de cada versão alternadas (A/B/B/A), 1.7.0 contra 1.7.1:

| Variável | Padrão | O que faz |
|---|---|---|
| `CLANCY_BUFOBJ_MAPPED` | ligado (`0` desliga) | As cópias dos buffers do jogo ficam na memória da placa que o processador escreve direto (Resizable BAR), na hora em que o jogo escreve, em vez de passar pela fila de cópia antes de cada envio; sem Resizable BAR fica o caminho antigo |
| `CLANCY_ZERO_LOOPS` | ligado (`0` desliga) | Em processadores sem a instrução `clzero` do console (Intel), os laços do jogo que limpam memória rodam como código comum do Clancy, em vez de uma exceção interceptada por laço (cerca de 30 mil por segundo) |

| Saída | FPS médio | Quadro mediano | 1% mais lento (P99) |
|---|---|---|---|
| 1280x720, desenhado em 640x360 (FSR Desempenho) | 38,4 para 43,3 (+13 %) | 24,7 para 23,0 ms (-7 %) | 40,7 para 30,3 ms (-26 %) |
| 1280x720 | 38,0 para 42,3 (+11 %) | 25,2 para 23,3 ms (-7 %) | 41,2 para 30,1 ms (-27 %) |
| 2560x1440 | 29,1 para 29,5 (o limite é a placa) | 34,2 para 33,8 ms | 43,4 para 36,4 ms (-16 %) |

O ganho é do lado do processador: onde a placa é o limite (2560x1440 nessa
placa) ele aparece como menos quadros lentos, não como FPS médio maior; numa
resolução menor, ou com um processador mais lento, aparece como mais FPS.

## Deu problema?

| O que acontece | O que fazer |
|---|---|
| Fecha na hora / "no device" | Falta o DirectX: clique em **Baixar** em **Início > Status**, no launcher. |
| Placa NVIDIA: fecha com "Device Lost" / 0x887A0005 depois de um tempo | O espaço de shaders do driver está no padrão de 512 MB. Clique com o botão direito em **`nvidia-shader-heap.cmd`**, na pasta do Clancy > **Executar como administrador**: ele ajusta para 2048 MB só para o `clancy.exe` (um perfil do driver chamado "Clancy (shader heap)"). Uma vez basta. |
| Fecha ou trava depois de um tempo, sem erro de placa | Memória virtual: o jogo usa de 24 a 30 GB numa sessão longa. A RAM e o arquivo de paginação juntos precisam de pelo menos 40 GB; desde a 1.7.3 o launcher não abre o jogo com menos e mostra o passo a passo, com os tamanhos a digitar (Iniciar, digite "Exibir configurações avançadas do sistema", Desempenho: Configurações, Avançado, Memória virtual: Alterar). |
| A primeira abertura demora muito | É a preparação dos shaders: acompanhe o contador. |
| Imagem borrada num monitor 1440p ou 1080p | Em **Gráficos > Imagem**, deixe ligado *Imagem no tamanho da tela*; use o FSR nativo. |
| Pequenos engasgos na primeira vez que vê um lugar | Normal: o Clancy guarda o que foi preparado para as próximas vezes. |
| Controle de PlayStation não funciona | Feche o Steam e o DS4Windows, que pegam o controle. |
| Outro problema | Na página **Suporte**, em *Logs para relatar um bug*, clique em **Gerar zip** e abra uma [issue](https://github.com/ka1qux/clancy-larp/issues) com ele. O Suporte também mostra o último crash do jogo com o que tentar. |

O resto da documentação (opções avançadas, como funciona, compilar a partir
do código) está no [README em inglês](README.md).

## Apoie

O Clancy é gratuito e de código aberto. Se quiser apoiar o desenvolvimento: https://ko-fi.com/ka1qux

Pix (Brasil): https://livepix.gg/ka1qux
