"""Build crates/ui/locales/pt-BR/LC_MESSAGES/openwincache-ui.po from the
translated message catalog.

Slint bundles this file at compile time (see crates/ui/build.rs). The message
ids are the bare English source strings because the build sets
DefaultTranslationContext::None.
"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEST = ROOT / "crates" / "ui" / "locales" / "pt-BR" / "LC_MESSAGES" / "openwincache-ui.po"

# msgid -> Brazilian Portuguese
T = {
    "SSD Cache": "Cache SSD",
    "Target HDD": "HD de destino",
    "Not configured": "Não configurado",
    "Write-Through": "Write-through",
    "HDD EWMA: 0 us  |  SSD EWMA: 0 us": "EWMA do HD: 0 us  |  EWMA do SSD: 0 us",
    "Read: 0.0 MiB  |  Written (Wear): 0.0 MiB": "Lido: 0,0 MiB  |  Gravado (desgaste): 0,0 MiB",
    "Read: 0.0 MiB  |  Written: 0.0 MiB": "Lido: 0,0 MiB  |  Gravado: 0,0 MiB",
    "0.0 / 0.0 MiB (0.0%)": "0,0 / 0,0 MiB (0,0%)",
    "Hits: 0  |  Misses: 0  |  Dirty Hits: 0  |  Evictions: 0  |  Bypasses: 0":
        "Acertos: 0  |  Perdas: 0  |  Acertos sujos: 0  |  Expulsões: 0  |  Desvios: 0",
    "Never checked": "Nunca verificado",
    "What's new in OpenWinCache": "Novidades no OpenWinCache",
    "Getting your accelerated drive ready… Windows is still starting your drives.":
        "Preparando sua unidade acelerada… O Windows ainda está iniciando suas unidades.",
    "Sandbox": "Sandbox",
    "Running": "Em execução",
    "Home": "Início",
    "Performance": "Desempenho",
    "Rules & pre-warm": "Regras e pré-aquecimento",
    "Storage": "Armazenamento",
    "Settings": "Configurações",
    "Scanning folder…": "Verificando pasta…",
    "Pre-warming…": "Pré-aquecendo…",
    "Setup wizard": "Assistente de configuração",
    "Ready to install: OpenWinCache ": "Pronto para instalar: OpenWinCache ",
    "Downloading OpenWinCache ": "Baixando o OpenWinCache ",
    "…": "…",
    "Verifying OpenWinCache ": "Verificando o OpenWinCache ",
    "Launching OpenWinCache ": "Iniciando o OpenWinCache ",
    " Setup…": " Configuração…",
    "Update available: OpenWinCache ": "Atualização disponível: OpenWinCache ",
    "The installer has been downloaded and verified. Install whenever you're ready.":
        "O instalador foi baixado e verificado. Instale quando quiser.",
    "Downloading installer from GitHub…": "Baixando o instalador do GitHub…",
    "Checking SHA-256 checksum against the release.":
        "Verificando o checksum SHA-256 em relação ao lançamento.",
    "Approve the Windows prompt if asked. OpenWinCache will close while Setup runs.":
        "Aprove o prompt do Windows se solicitado. O OpenWinCache será fechado enquanto a Configuração é executada.",
    "A new pre-release update is available on your Pre-release channel.":
        "Uma nova atualização de pré-lançamento está disponível no seu canal de Pré-lançamento.",
    "A new stable release of OpenWinCache is available to download.":
        "Uma nova versão estável do OpenWinCache está disponível para download.",
    "View progress": "Ver progresso",
    "View details": "Ver detalhes",
    "Download update": "Baixar atualização",
    "Install now": "Instalar agora",
    "Read-only mode": "Modo somente leitura",
    "Administrator permissions are required to change caching settings on this PC.":
        "Permissões de administrador são necessárias para alterar as configurações de cache neste PC.",
    "Restarting…": "Reiniciando…",
    "Restart as administrator": "Reiniciar como administrador",
    "Gaming & apps": "Jogos e aplicativos",
    "Media & video": "Mídia e vídeo",
    "Off": "Desativado",
    "Never": "Nunca",
    " GB read": " GB lidos",
    "On": "Ativado",
    "Your hard drive is being accelerated": "Seu HD está sendo acelerado",
    " profile  ·  Running for ": " perfil  ·  Em execução há ",
    "SSD cache": "Cache SSD",
    "Accelerated drive": "Unidade acelerada",
    " of reads from SSD": " das leituras vêm do SSD",
    "Cache hit rate": "Taxa de acertos do cache",
    "Reads served from the SSD": "Leituras atendidas pelo SSD",
    "Cache used": "Cache em uso",
    "Speed-up": "Ganho de velocidade",
    "Compared with reading the hard drive": "Comparado à leitura do HD",
    "Pending writes": "Gravações pendentes",
    "None": "Nenhum",
    "Write-through saves every write immediately": "O write-through grava cada escrita imediatamente",
    "Activity": "Atividade",
    "SSD cache traffic": "Tráfego do cache SSD",
    "Hard drive traffic": "Tráfego do HD",
    "Average response time": "Tempo médio de resposta",
    "Cache statistics": "Estatísticas do cache",
    "iSCSI connection": "Conexão iSCSI",
    "Maintenance": "Manutenção",
    "Write pending data to the hard drive": "Gravar dados pendentes no HD",
    "Immediately flushes everything waiting in the write-back journal.":
        "Grava imediatamente tudo o que está aguardando no diário de write-back.",
    "Flush now": "Gravar agora",
    "Clear the cache": "Limpar o cache",
    "Removes all cached data. The cache refills automatically as you use the drive.":
        "Remove todos os dados em cache. O cache é preenchido automaticamente conforme você usa a unidade.",
    "Clear cache": "Limpar cache",
    "Change cache setup": "Alterar configuração do cache",
    "Choose a different SSD, hard drive, cache size or mode.":
        "Escolha um SSD, HD, tamanho de cache ou modo diferente.",
    "Pick the profile that matches how you use the accelerated drive. Profiles adjust the settings below for you.":
        "Escolha o perfil que combina com o seu uso da unidade acelerada. Os perfis ajustam as configurações abaixo para você.",
    "Workload profile": "Perfil de uso",
    "Balanced": "Equilibrado",
    "Learns what you use most and keeps it fast. Best for everyday use.":
        "Aprende o que você mais usa e mantém rápido. Ideal para o uso diário.",
    "Keeps game assets hot and skips one-off large copies.":
        "Mantém os recursos dos jogos aquecidos e ignora cópias grandes isoladas.",
    "Reads ahead for smooth playback and scrubbing of large files.":
        "Faz leitura antecipada para reprodução e navegação suaves em arquivos grandes.",
    "Unsaved changes": "Alterações não salvas",
    "Select Apply to save your fine-tuning, or Discard to undo.":
        "Selecione Aplicar para salvar seus ajustes ou Descartar para desfazer.",
    "Custom settings active": "Configurações personalizadas ativas",
    "Pick a profile above to switch back to a preset.":
        "Escolha um perfil acima para voltar a uma predefinição.",
    "Fine-tuning": "Ajustes finos",
    "Skip large sequential reads": "Ignorar leituras sequenciais grandes",
    "Bypass the cache for long, continuous reads like big file copies or backups to reduce SSD wear.":
        "Ignora o cache em leituras longas e contínuas, como cópias grandes ou backups, para reduzir o desgaste do SSD.",
    "Large read threshold": "Limite de leitura grande",
    "Continuous reads longer than this are skipped instead of cached.":
        "Leituras contínuas maiores que isso são ignoradas em vez de armazenadas em cache.",
    "Continuous reads longer than this are handled as sequential.":
        "Leituras contínuas maiores que isso são tratadas como sequenciais.",
    "Sequential read-ahead": "Leitura antecipada sequencial",
    'Unavailable while "Skip large sequential reads" is on.':
        'Indisponível enquanto "Ignorar leituras sequenciais grandes" estiver ativado.',
    "Extra data preloaded ahead of sequential reads for smoother video.":
        "Dados extras pré-carregados antes de leituras sequenciais para vídeos mais suaves.",
    "Keep newly saved files cached": "Manter arquivos recém-salvos em cache",
    "Files you just wrote stay in the SSD cache so reopening them is fast.":
        "Os arquivos que você acabou de gravar permanecem no cache SSD para que reabri-los seja rápido.",
    "Applies in Write-back mode only. In Write-through mode, writes go straight to the hard drive.":
        "Aplica-se apenas ao modo Write-back. No modo Write-through, as gravações vão direto para o HD.",
    "Defer-write delay": "Atraso de gravação",
    "Wait before flushing dirty writes to the hard drive so repeated changes merge and short-lived temp files are skipped. Flushes early if the write buffer fills up.":
        "Aguarda antes de gravar as gravações sujas no HD para que alterações repetidas sejam mescladas e arquivos temporários de curta duração sejam ignorados. Grava antes se o buffer de gravação encher.",
    "Trial space for new data": "Espaço de teste para novos dados",
    "Cache share for newly read data until reused. Protects frequent files from one-off reads.":
        "Parcela do cache para dados recém-lidos até serem reutilizados. Protege arquivos frequentes contra leituras isoladas.",
    "Usage history window": "Janela de histórico de uso",
    "Older file popularity halves after this much data is read. Lower adapts faster; idle time never resets it.":
        "A popularidade de arquivos antigos cai pela metade após essa quantidade de dados lida. Valores menores se adaptam mais rápido; o tempo ocioso nunca a reinicia.",
    "Discard": "Descartar",
    "Apply": "Aplicar",
    "Exclude a file type": "Excluir um tipo de arquivo",
    "Exclude a folder": "Excluir uma pasta",
    "Always cache a folder": "Sempre armazenar em cache uma pasta",
    "Rules decide what the SSD cache keeps. Exclusions always win over pinned folders, and both take priority over the workload profile.":
        "As regras decidem o que o cache SSD mantém. Exclusões sempre prevalecem sobre pastas fixadas, e ambas têm prioridade sobre o perfil de uso.",
    "Add a rule": "Adicionar uma regra",
    "File extension, for example mkv or zip": "Extensão de arquivo, por exemplo mkv ou zip",
    "Folder path, for example ": "Caminho da pasta, por exemplo ",
    "Browse": "Procurar",
    "Add rule": "Adicionar regra",
    "Files with this extension will never be cached. Useful for large videos or archives you only read once.":
        "Arquivos com esta extensão nunca serão armazenados em cache. Útil para vídeos grandes ou arquivos compactados que você lê apenas uma vez.",
    "Nothing inside this folder on ": "Nada dentro desta pasta em ",
    " will be cached.": " será armazenado em cache.",
    "Nothing inside this folder on your cached drive will be cached.":
        "Nada dentro desta pasta na sua unidade em cache será armazenado em cache.",
    "Data in this folder on ": "Os dados nesta pasta em ",
    " is always kept in the cache, ideal for a favourite game.":
        " são sempre mantidos no cache, ideal para um jogo favorito.",
    "Data in this folder on your cached drive is always kept in the cache, ideal for a favourite game.":
        "Os dados nesta pasta na sua unidade em cache são sempre mantidos no cache, ideal para um jogo favorito.",
    "Pre-warm a folder": "Pré-aquecer uma pasta",
    "Load a folder from your cached drive (": "Carrega uma pasta da sua unidade em cache (",
    ") into the SSD cache. Uses free space first, replaces only lower-priority cold data, and protects pinned and actively hot files.":
        ") no cache SSD. Usa primeiro o espaço livre, substitui apenas dados frios de prioridade menor e protege arquivos fixados e em uso ativo.",
    "Load a folder from your cached drive into the SSD cache. Uses free space first, replaces only lower-priority cold data, and protects pinned and actively hot files.":
        "Carrega uma pasta da sua unidade em cache no cache SSD. Usa primeiro o espaço livre, substitui apenas dados frios de prioridade menor e protege arquivos fixados e em uso ativo.",
    "Pre-warm": "Pré-aquecer",
    "Cancelling…": "Cancelando…",
    "Cancel": "Cancelar",
    "Your rules": "Suas regras",
    "Your rules (": "Suas regras (",
    "No rules yet": "Ainda não há regras",
    "Everything on the drive is cached automatically based on how often you use it.":
        "Tudo na unidade é armazenado em cache automaticamente com base na frequência de uso.",
    "Always cached folder": "Pasta sempre em cache",
    "Excluded folder": "Pasta excluída",
    "Excluded file type": "Tipo de arquivo excluído",
    "Pinned": "Fixado",
    "Excluded": "Excluído",
    "Current setup": "Configuração atual",
    "Cache partition": "Partição de cache",
    "Cache drive": "Unidade de cache",
    " GB cache": " GB de cache",
    "Change setup": "Alterar configuração",
    "Stop caching": "Parar cache",
    "Stop caching this drive?": "Parar de armazenar esta unidade em cache?",
    "All pending writes will be saved to your hard drive first, and direct Windows access to the hard drive will be restored. Close any apps using files on the drive before continuing.":
        "Todas as gravações pendentes serão salvas no HD primeiro, e o acesso direto do Windows ao HD será restaurado. Feche todos os aplicativos que usam arquivos na unidade antes de continuar.",
    "Also delete the cache file from your SSD after flushing":
        "Também excluir o arquivo de cache do SSD após a gravação",
    "Confirm stop caching": "Confirmar parada do cache",
    "Caching mode": "Modo de cache",
    "Write-back": "Write-back",
    "Fastest": "Mais rápido",
    "Writes land on the SSD first and are copied to the hard drive in the background. Faster writes, with a journal that protects against crashes.":
        "As gravações vão primeiro para o SSD e são copiadas para o HD em segundo plano. Gravações mais rápidas, com um diário que protege contra falhas.",
    "Write-through": "Write-through",
    "Safest": "Mais seguro",
    "Every write goes to the hard drive before it's confirmed. The SSD only speeds up reads, so nothing is ever at risk.":
        "Cada gravação vai para o HD antes de ser confirmada. O SSD acelera apenas as leituras, então nada fica em risco.",
    "Don't bring the hard drive online in Disk Management while data is still waiting to be written.":
        "Não coloque o HD online no Gerenciamento de Disco enquanto houver dados aguardando gravação.",
    "Cache size": "Tamanho do cache",
    "How much SSD space the cache file may use (currently ":
        "Quanto espaço do SSD o arquivo de cache pode usar (atualmente ",
    " GB, up to ": " GB, até ",
    " GB available with 5 GB kept free).": " GB disponíveis com 5 GB mantidos livres).",
    "Resize": "Redimensionar",
    "Fixed to the size of the dedicated cache partition.":
        "Fixo ao tamanho da partição de cache dedicada.",
    "Drives on this PC": "Unidades neste PC",
    "Disk ": "Disco ",
    "System": "Sistema",
    "Offline": "Offline",
    "SSD": "SSD",
    "HDD": "HD",
    "Connecting to OpenWinCache…": "Conectando ao OpenWinCache…",
    "OpenWinCache isn't running": "O OpenWinCache não está em execução",
    "Try again": "Tentar novamente",
    ", partition ": ", partição ",
    "How should the cache be stored?": "Como o cache deve ser armazenado?",
    "Choose an SSD for the cache": "Escolha um SSD para o cache",
    "Choose a cache partition": "Escolha uma partição de cache",
    "Choose the drive to speed up": "Escolha a unidade a acelerar",
    "Size and behaviour": "Tamanho e comportamento",
    "Review and turn on": "Revisar e ativar",
    "OpenWinCache keeps the data you use most from your hard drive on a fast SSD. Choose where that cache lives.":
        "O OpenWinCache mantém no SSD os dados do seu HD que você mais usa. Escolha onde esse cache ficará.",
    "Pick a fast drive with free space. A 5 GB safety reserve is always left free on it.":
        "Escolha uma unidade rápida com espaço livre. Uma reserva de segurança de 5 GB é sempre mantida livre nela.",
    "Select a GPT partition on a non-system SSD that has been prepared for OpenWinCache.":
        "Selecione uma partição GPT em um SSD que não seja o do sistema e que tenha sido preparado para o OpenWinCache.",
    "Pick the slower hard drive you want to accelerate. The Windows drive and the cache SSD can't be selected.":
        "Escolha o HD mais lento que você deseja acelerar. A unidade do Windows e o SSD de cache não podem ser selecionados.",
    "Decide how much SSD space to use and how the cache should behave. You can change these later.":
        "Decida quanto espaço do SSD usar e como o cache deve se comportar. Você pode alterar isso depois.",
    "Check your choices, then turn on caching. You can change any of this later from Storage.":
        "Confira suas escolhas e ative o cache. Você pode alterar tudo isso depois em Armazenamento.",
    "Setup": "Configuração",
    "Setup · Sandbox mode": "Configuração · Modo sandbox",
    "Storage method": "Método de armazenamento",
    "Cache file": "Arquivo de cache",
    "Dedicated partition": "Partição dedicada",
    "Not chosen yet": "Ainda não escolhido",
    "Drive to speed up": "Unidade a acelerar",
    " GB  ·  ": " GB  ·  ",
    "Review": "Revisar",
    "Cancel setup": "Cancelar configuração",
    "Step ": "Etapa ",
    " of 5": " de 5",
    "Administrator permissions required": "Permissões de administrador necessárias",
    "Setting up caching on a real drive requires administrator permissions. Restart as administrator before continuing.":
        "Configurar o cache em uma unidade real exige permissões de administrador. Reinicie como administrador antes de continuar.",
    "Couldn't turn on caching": "Não foi possível ativar o cache",
    "Recommended": "Recomendado",
    "Creates a cache file on an existing SSD drive, such as C: or a second SSD. Safe, easy to remove, and you can resize it at any time.":
        "Cria um arquivo de cache em um SSD existente, como C: ou um segundo SSD. Seguro, fácil de remover e você pode redimensioná-lo a qualquer momento.",
    "Advanced": "Avançado",
    "Uses a raw partition prepared for OpenWinCache for direct access with no file system overhead. Requires an SSD that isn't your Windows drive.":
        "Usa uma partição bruta preparada para o OpenWinCache para acesso direto sem sobrecarga do sistema de arquivos. Requer um SSD que não seja a unidade do Windows.",
    "Either way, your hard drive stays a normal NTFS drive and keeps all its files.":
        "De qualquer forma, seu HD continua sendo uma unidade NTFS normal e mantém todos os seus arquivos.",
    "Local Disk": "Disco Local",
    "  ·  Windows drive": "  ·  Unidade do Windows",
    "Hard drive": "HD",
    " GB free of ": " GB livres de ",
    "  ·  up to ": "  ·  até ",
    "  ·  not enough free space": "  ·  espaço livre insuficiente",
    " GB for the cache": " GB para o cache",
    "Cache file location": "Local do arquivo de cache",
    "File path": "Caminho do arquivo",
    "Choose where the cache file is created. The default is fine for most people.":
        "Escolha onde o arquivo de cache será criado. O padrão é adequado para a maioria das pessoas.",
    "  ·  Partition ": "  ·  Partição ",
    "Ready": "Pronto",
    "Windows disk": "Disco do Windows",
    "Not prepared": "Não preparado",
    "No partitions found.": "Nenhuma partição encontrada.",
    "Need a partition?": "Precisa de uma partição?",
    "Prepare a partition with diskpart": "Prepare uma partição com o diskpart",
    "set id=6f8c1b2e-4d3a-4c55-9a7e-0c4f0e5a1b77  (non-system SSD only)":
        "set id=6f8c1b2e-4d3a-4c55-9a7e-0c4f0e5a1b77  (somente SSD que não seja o do sistema)",
    "Use a cache file instead": "Usar um arquivo de cache em vez disso",
    "  ·  No drive letters": "  ·  Sem letras de unidade",
    "\nContains Windows, so it can't be accelerated.":
        "\nContém o Windows, portanto não pode ser acelerado.",
    "\nThis disk holds the cache, so it can't be accelerated.":
        "\nEste disco contém o cache, portanto não pode ser acelerado.",
    "Cache SSD": "SSD de cache",
    "SSD space for the cache": "Espaço no SSD para o cache",
    "Up to ": "Até ",
    " GB available on ": " GB disponíveis em ",
    " GB free).": " GB livres).",
    "A dedicated partition is always used in full.":
        "Uma partição dedicada é sempre usada por completo.",
    "What do you mostly use this drive for?": "Para que você mais usa esta unidade?",
    "Default": "Padrão",
    "Learns what you use most and keeps it fast.": "Aprende o que você mais usa e mantém rápido.",
    "Reads ahead for smooth playback of large files.":
        "Faz leitura antecipada para reprodução suave de arquivos grandes.",
    "Custom": "Personalizado",
    "Start balanced, then fine-tune it yourself later.":
        "Comece equilibrado e ajuste fino depois.",
    "Writes land on the SSD first and are copied to the hard drive in the background. Don't bring the hard drive online in Disk Management while data is pending.":
        "As gravações vão primeiro para o SSD e são copiadas para o HD em segundo plano. Não coloque o HD online no Gerenciamento de Disco enquanto houver dados pendentes.",
    "Every write goes straight to the hard drive. The SSD only speeds up reads, so your data is never at risk.":
        "Cada gravação vai direto para o HD. O SSD acelera apenas as leituras, então seus dados nunca ficam em risco.",
    "Your choices": "Suas escolhas",
    "Change": "Alterar",
    "Back": "Voltar",
    "Next": "Avançar",
    "Turning on…": "Ativando…",
    "Turn on caching": "Ativar cache",
    "Checking for updates…": "Verificando atualizações…",
    "You're up to date": "Você está atualizado",
    "Couldn't check for updates": "Não foi possível verificar atualizações",
    "Verifying downloaded installer…": "Verificando o instalador baixado…",
    "Ready to install OpenWinCache ": "Pronto para instalar o OpenWinCache ",
    "Update available: ": "Atualização disponível: ",
    "OpenWinCache ": "OpenWinCache ",
    "Pre-release": "Pré-lançamento",
    "Stable": "Estável",
    "Looking for new releases on the ": "Buscando novas versões no canal ",
    " channel.": ".",
    "OpenWinCache v": "OpenWinCache v",
    " is the latest version on the ": " é a versão mais recente no canal ",
    "Installer downloaded and verified. Select Install now to run Setup — pending writes will be safely flushed and your settings preserved.":
        "Instalador baixado e verificado. Selecione Instalar agora para executar a Configuração — as gravações pendentes serão salvas com segurança e suas configurações preservadas.",
    "Approve the Windows prompt if asked. OpenWinCache will close while Setup updates your installation.":
        "Aprove o prompt do Windows se solicitado. O OpenWinCache será fechado enquanto a Configuração atualiza sua instalação.",
    "Released ": "Lançado em ",
    "Installer size: ": "Tamanho do instalador: ",
    "Your cache settings and data are preserved during upgrades.":
        "As configurações e os dados do cache são preservados durante as atualizações.",
    "Installed version: v": "Versão instalada: v",
    "Checking…": "Verificando…",
    "Check for updates": "Verificar atualizações",
    "Download on GitHub": "Baixar no GitHub",
    "Cancel download": "Cancelar download",
    "Launching Setup…": "Iniciando a Configuração…",
    "View on GitHub": "Ver no GitHub",
    "Check again": "Verificar novamente",
    "Installed: v": "Instalado: v",
    "What's new in ": "Novidades em ",
    "Release channel": "Canal de lançamento",
    "Choose which GitHub Releases OpenWinCache checks for updates.":
        "Escolha quais GitHub Releases o OpenWinCache verifica em busca de atualizações.",
    "Official releases tested for everyday use. Skips alpha, beta, and release-candidate builds.":
        "Lançamentos oficiais testados para uso diário. Ignora compilações alfa, beta e candidatas a lançamento.",
    "Early access": "Acesso antecipado",
    "Receive alpha, beta, and release-candidate builds as soon as they're published, plus stable releases.":
        "Receba compilações alfa, beta e candidatas a lançamento assim que forem publicadas, além de lançamentos estáveis.",
    "Preferences": "Preferências",
    "Check for updates automatically": "Verificar atualizações automaticamente",
    "Checks GitHub Releases in the background when you open OpenWinCache and once per day.":
        "Verifica o GitHub Releases em segundo plano quando você abre o OpenWinCache e uma vez por dia.",
    "About": "Sobre",
    "User-mode block-level SSD cache for Windows · Licensed under GPL-3.0":
        "Cache SSD em nível de bloco no modo de usuário para Windows · Licenciado sob GPL-3.0",
    "What's new": "Novidades",
    "GitHub": "GitHub",
    "  ·  Thanks for updating OpenWinCache": "  ·  Obrigado por atualizar o OpenWinCache",
    "Release notes for your installed version of OpenWinCache":
        "Notas de versão da versão instalada do OpenWinCache",
    "Loading release notes from GitHub…": "Carregando notas de versão do GitHub…",
    "You're now running OpenWinCache ": "Agora você está executando o OpenWinCache ",
    "You can read the full changelog on GitHub using the link below.":
        "Você pode ler o changelog completo no GitHub pelo link abaixo.",
    "View full release on GitHub": "Ver lançamento completo no GitHub",
    "Got it": "Entendi",
}


def po_quote(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def main() -> int:
    messages = [line for line in (ROOT / "tools" / "tr_messages.txt").read_text(encoding="utf-8").split("\n") if line]
    # tr_messages.txt joins raw (already unescaped) msgids with newlines, so a
    # msgid that itself starts with a newline produced a leading blank line.
    raw = (ROOT / "tools" / "tr_messages.txt").read_text(encoding="utf-8")
    messages = raw.split("\n")
    if messages and messages[-1] == "":
        messages.pop()
    fixed = []
    i = 0
    while i < len(messages):
        if messages[i] == "" and i + 1 < len(messages) and messages[i + 1].startswith("Contains Windows"):
            fixed.append("\n" + messages[i + 1])
            i += 2
        elif messages[i] == "" and i + 1 < len(messages) and messages[i + 1].startswith("This disk holds"):
            fixed.append("\n" + messages[i + 1])
            i += 2
        else:
            fixed.append(messages[i])
            i += 1

    missing = [m for m in fixed if m not in T]
    if missing:
        print(f"{len(missing)} msgid(s) without translation:")
        for m in missing:
            print("  " + repr(m))
        return 1

    entries = [
        "# Brazilian Portuguese translation for OpenWinCache.",
        "# This file is distributed under the same license as the project (GPL-3.0-or-later).",
        "msgid \"\"",
        "msgstr \"\"",
        '"Project-Id-Version: OpenWinCache 0.7.0\\n"',
        '"Report-Msgid-Bugs-To: \\n"',
        '"PO-Revision-Date: 2026-12-08\\n"',
        '"Language: pt_BR\\n"',
        '"MIME-Version: 1.0\\n"',
        '"Content-Type: text/plain; charset=UTF-8\\n"',
        '"Content-Transfer-Encoding: 8bit\\n"',
        '"Plural-Forms: nplurals=2; plural=(n > 1);\\n"',
    ]
    for msg in fixed:
        entries.append("")
        entries.append("msgid " + po_quote(msg))
        entries.append("msgstr " + po_quote(T[msg]))

    DEST.parent.mkdir(parents=True, exist_ok=True)
    DEST.write_text("\n".join(entries) + "\n", encoding="utf-8", newline="")
    print(f"{len(fixed)} messages written to {DEST}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
