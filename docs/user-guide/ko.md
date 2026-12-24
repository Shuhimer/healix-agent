# 한국어 안내

HEALIX는 터미널에서 코드를 고치고 시스템을 살피는 에이전트입니다. 실행 파일
하나로 동작하며, 데몬을 켜 두면 터미널을 닫아도 작업이 계속됩니다.

```sh
healix                           # 처음이면 설정부터, 그다음 대화 시작
healix run "빌드가 왜 실패하는지 알려줘"
```

처음 실행하면 서비스, API 키, 모델을 차례로 고릅니다. 방향키와 Enter로 선택하고,
직접 입력하는 것은 API 키뿐입니다(붙여넣기). 모델 목록은 그 키로 서비스에서
가져옵니다. 다시 하려면 `healix init --force`를 실행하세요.

모든 파일은 홈 디렉터리의 `.healix` 폴더에 있습니다. 설정은
`~/.healix/settings.json`입니다. 0.1.2까지의 파일은 처음 실행할 때 옮깁니다.

컴퓨터에 Claude Code, OpenCode, Pi, Codex가 있으면 `healix init`이 찾아서
제공자, 모델, MCP 서버, 권한 규칙, 스킬 등을 가져올지 묻습니다. 가져올 내용을
먼저 보여 주고, API 키는 복사하지 않고 있는 위치만 적습니다. 구독 로그인은 그
프로그램 전용이므로 API 키가 따로 필요합니다. 확인 없이 실행을 허용하는 규칙은
한 번 더 묻습니다. 나중에는 `healix config import`를 쓰고, `--dry-run`을 붙이면
내용만 확인합니다.

화면은 영어이고, 대화는 입력한 언어로 답합니다. 한국어 화면을 쓰려면
`healix config set language.interface ko`를 실행하세요.

설정은 `settings.json` 하나이고 Claude Code의 설정 파일과 형식이 같습니다.
HEALIX에만 있는 설정은 `healix` 키 아래에 씁니다. 이미 Claude Code를 쓰고
있다면 `healix config import`로 권한 규칙과 훅 등을 그대로 가져올 수 있습니다.

```json
{
  "model": "claude/모델-이름",
  "language": "auto",
  "permissions": {
    "defaultMode": "default",
    "allow": ["Bash(npm run *)"],
    "deny": ["Read(./.env)"]
  },
  "healix": {
    "providers": {
      "claude": { "kind": "anthropic", "api_key": "sk-ant-발급받은-키" }
    }
  }
}
```

`api_key`에는 키를 그대로 넣습니다. 파일은 본인만 읽을 수 있게 저장하고, 화면과
로그에서는 키를 가립니다. 파일을 다른 사람과 나누거나 저장소에 둔다면
`env:변수이름`처럼 위치만 적을 수도 있습니다.

Claude Code보다 엄격한 점이 있습니다. `allow` 규칙이 있어도 데이터를 지우거나
시스템을 바꾸는 명령(R4)은 매번 묻고, 프로젝트 안의 설정 파일은 `deny`와
`ask`만 적용합니다. 자세한 내용은 [설정](configuration.md)에 있습니다.

## 작업 중에 입력하기

| 입력 | 결과 |
| --- | --- |
| 그냥 입력하고 Enter | 에이전트가 다음 단계에서, 또는 쓰고 있던 답변 직후에 읽고 함께 처리합니다 |
| `/queue 내용` | 현재 작업이 끝난 뒤 실행 |
| `/now 내용` | 현재 작업을 멈추고 바로 실행 |
| `/branch 내용` | 이 대화를 복사한 세션에서 실행(화면은 그대로) |
| `/side 내용` | 같은 폴더의 빈 새 세션에서 실행(화면은 그대로) |

Enter를 항상 "끝난 뒤 실행"으로 쓰려면
`healix config set execution.while_busy queue`를 실행하세요.

Esc를 누르면 작업을 멈춥니다. 입력하던 글은 그대로 남습니다.

## 단축키

빈 입력창에서 `?`를 누르면 목록이 나옵니다.

| 키 | 동작 |
| --- | --- |
| Esc | 작업 중단. 두 번 누르면 입력 지우기(↑로 되살림). 입력창이 비어 있으면 이전 프롬프트로 돌아가기 |
| Shift+Tab | 권한 모드 전환 |
| Ctrl+O | 줄여서 표시한 최근 결과 전체 보기, 다시 누르면 그 앞 결과. 승인 중에는 전체 정보 |
| Ctrl+R | 이전 프롬프트 검색 |
| Ctrl+G | `$VISUAL` 또는 `$EDITOR` 편집기로 작성 |
| Ctrl+V, Alt+V | 클립보드의 이미지 첨부 |
| Alt+Enter, Ctrl+J, `\` 뒤 Enter | 줄바꿈 |
| Ctrl+D | 나가기 |
| Ctrl+B 다음 S N P C O | 다른 세션, 다음, 이전, 새 세션, 대시보드 |

긴 글을 붙여넣으면 입력창에는 한 단어로 표시되고 전체가 전송됩니다. `/clear`는 같은
폴더에서 새 대화를 시작하며, 이전 대화는 `/resume`에 남습니다.

## 상태 줄

입력창 아래에 권한 모드, 모델, git 브랜치, 컨텍스트 사용률, 대기 중이거나 실행 중인
작업이 표시됩니다. 컨텍스트는 70%부터 노란색, 90%부터 빨간색입니다.

| 명령 | 동작 |
| --- | --- |
| `/statusline` | 표시할 항목 고르기. ← →로 순서를 바꿉니다. 폴더, 토큰, 캐시 비율, 세션 제목 등도 있습니다 |
| `/statusline command 프로그램` | 프로그램이 출력한 줄을 함께 표시. Claude Code용 스크립트도 쓸 수 있습니다 |
| `/statusline off` | 프로그램 사용 중지 |
| `/statusline default` | 처음 상태로 되돌리기 |

모델 요금은 알 수 없으므로 비용은 표시하지 않습니다. 자세한 내용은
[설정](configuration.md#status-line)에 있습니다.

## 승인과 권한 모드

에이전트가 무언가를 바꾸기 전에는 실행할 내용과 함께 목록이 뜹니다. "예", "예, 이
세션에서 비슷한 작업은 다시 묻지 않음", "아니요" 중에서 방향키와 Enter로 고릅니다.
Esc는 거부입니다. 다른 글을 입력하던 중에 목록이 뜨면 그 글은 답으로 처리하지 않고
보관합니다. 위험한 작업은 "아니요"에서 시작합니다.

Shift+Tab으로 이 세션의 모드를 바로 바꿉니다. 현재 모드는 입력창 아래에 표시됩니다.

| 표시(영어 화면) | 뜻 |
| --- | --- |
| asks before changes | 기본값. 변경 전에 묻습니다 |
| accepts edits | 작업 폴더 안의 파일 수정은 묻지 않습니다. 나머지는 묻습니다 |
| read only | 아무것도 바꾸지 않습니다. 질문이나 계획에 좋습니다 |

## 파일 첨부

프롬프트에 `@src/main.rs`처럼 쓰면 파일 내용이 함께 전달됩니다. 이름에 공백이 있으면
`@"내 메모.txt"`, 폴더 목록은 `@src/`입니다. 큰 파일은 앞부분만 전달됩니다. 에이전트가
읽을 수 없는 파일은 첨부되지 않습니다.

`@shot.png`처럼 쓰면 모델에 이미지(PNG, JPEG, GIF, WebP)를 보여 줍니다. 이미지를 터미널에
끌어다 놓으면 `@경로`가 입력됩니다(경로를 붙여넣어 주는 터미널만). 다른
호스트의 경로(`\\host\share`)는 그대로 텍스트로 남습니다. 에이전트가 직접 이미지를 볼
수도 있습니다. 이미지 하나는 3.75 MB, 한 변 8000픽셀까지이고, 대화 하나에는 20개, 모두 15 MB까지
들어갑니다. `/compact`로 자리를 만들 수 있습니다. 움직이는 이미지는 Claude가 첫 장면만 보고
OpenAI는 받지 않습니다. 화면 사진 속 비밀번호는 걸러지지 않고 그대로 서비스에 전달됩니다.

Ctrl+V를 누르면 클립보드의 이미지(예: 화면 캡처)를 첨부합니다. Windows 터미널은 대부분 Ctrl+V를
텍스트 붙여넣기에 쓰므로 Alt+V를 누르세요. 입력창에는 `[Image #1]`처럼 한 단어로 표시되며, 지우면
첨부되지 않습니다. 클립보드에 텍스트가 있으면 텍스트가 입력됩니다. 클립보드는 이 키를 누를 때만
읽습니다. 화살표로 다시 불러온 프롬프트에는 대화를 열어 둔 동안 이미지가 그대로 붙어 있고,
이미지가 없으면 보내기 전에 알려 줍니다. 다른 호스트의 세션에도 첨부할 수 있습니다(그 호스트도 이 버전 이상). SSH로 접속해서
HEALIX를 실행한 경우에는 클립보드가 내 PC에 있어 읽을 수 없으니, 파일을 옮긴 뒤 `@경로`를
입력하세요. Linux에는 `wl-clipboard` 또는 `xclip`이 필요합니다. 한 프롬프트의 이미지는 모두 합쳐
11 MB까지입니다.

모든 모델이 이미지를 받지는 않습니다. `openai_compatible` provider의 모델이 이미지를 받는다면
`supports_images`를 `true`로 설정하세요. 서비스가 이미지를 거부하면 한 줄로 알리고, 그 이미지
없이 대화를 계속합니다.

`@` 파일은 데몬이 읽습니다. 다른 호스트의 세션에서는 내 컴퓨터가 아니라 그 호스트의
파일입니다. 이미지를 먼저 그곳에 복사하거나 클립보드로 첨부하세요.

## 답변 복사

`/copy`는 마지막 답변을 에이전트가 쓴 Markdown 그대로 클립보드에 복사합니다. `/copy 2`는 그 앞
답변입니다. 답변에 코드 블록이 있으면 전체와 블록 중에서 고를 수 있습니다.

SSH로 접속했거나 Linux에 `wl-copy`, `xclip`, `xsel`이 없으면 터미널에 복사를 요청합니다(OSC 52,
약 75 KB까지). 터미널은 결과를 알려 주지 않으므로 "복사했습니다"가 아니라 "터미널로 보냈습니다"로
표시됩니다. tmux 3.2 이상에서는 `set-clipboard`가 `off`가 아니면 되고, 그보다 오래된 버전에서는
`on`으로 설정하세요. 파일로 저장하려면 `/export`를 사용하세요.

## 이전 세션

`healix resume` 또는 대화 중 `/history`로 목록을 엽니다. 입력하면 검색되고,
Enter는 열기, Ctrl+R은 제목 변경, Ctrl+B는 브랜치 생성, Ctrl+X는 보관,
Ctrl+D는 삭제입니다. 처음에는 현재 디렉터리의 세션만 보이고, Tab으로 전체와
전환합니다. 제목은 최근 프롬프트와 응답 5건을 모델이 요약해 짓고,
직접 바꾼 제목은 그대로 둡니다.

## 모델 바꾸기

모델을 여러 개 등록해 두고 대화 중 `/model`로 골라 씁니다. 방향키로 이동하고
Enter로 선택하며, 글자를 입력하면 검색됩니다. Tab을 누르면 서비스가 제공하는
모델을 모두 불러옵니다. 대화 내용은 그대로 이어집니다. 새 세션의 기본 모델은
`healix model select 제공자/모델`로 바꿉니다.

대화 중 `/login`으로 서비스를 추가하거나 키를 바꿀 수 있습니다. 다시 시작할 필요가
없습니다.

## 긴 대화 줄이기

`/compact`는 오래된 부분을 요약으로 바꿉니다. `/compact 데이터베이스 변경 위주로`
처럼 관점을 적을 수 있고, `/compact show`로 모델이 기억하는 내용을 보고
`/compact edit`로 직접 고칩니다. 세션을 넘어 남는 기억은 `/memory add 내용`,
`/memory edit ID`, `/memory delete ID`로 관리합니다.

줄인 뒤에도 사용자가 쓴 말은 자리가 허락하는 만큼 원문 그대로 남고, 나머지
원문은 에이전트가 필요할 때 찾아 읽습니다.

모델 서비스는 요청의 앞부분이 이전과 같으면 이미 읽은 내용(캐시)을 다시 씁니다.
HEALIX는 앞부분을 바꾸지 않고 뒤에만 덧붙입니다. 캐시에서 온 토큰 수는
`/context`와 `healix usage`에 나옵니다. 대화를 줄이거나 모델을 바꾸거나 도구를 새로
불러오면 캐시가 새로 시작됩니다. 직접 운영하는 vLLM은
`--enable-prompt-tokens-details`로 켜야 이 수치를 알려 줍니다.

모델 서버가 응답하지 않으면 간격을 늘려 가며 최대 10번 다시 시도합니다.

## 변경 확인과 되돌리기

| 입력 | 결과 |
| --- | --- |
| `/diff` | 에이전트가 파일에서 바꾼 내용 |
| `/undo` | 파일을 바꾼 가장 최근 요청의 변경을 되돌림. 다시 입력하면 그 앞 요청 |
| `/redo` | 되돌린 변경을 다시 적용 |
| `/rewind` | 이전 프롬프트로 돌아가기. 빈 입력창에서 Esc 두 번과 같음 |
| `!git status` | 명령을 직접 실행. 에이전트도 출력을 봅니다 |
| `/export 대화.md` | 대화를 새 파일로 저장 |

`/undo`는 에이전트가 파일 도구로 바꾼 것만 되돌립니다. 에이전트가 실행한
프로그램이 바꾼 파일은 git으로 되돌리세요. 같은 파일을 포매터 같은 명령이나
사람도 바꿨다면 바로 되돌리지 않고 어떤 파일인지 보여 준 뒤, 그 변경까지 버릴지
묻습니다. 버린 내용은 `/redo`로 다시 가져올 수 있습니다. 밖에서는
`healix session undo`에 `--force`를 붙이면 묻지 않고 되돌립니다.

### 이전 프롬프트로 돌아가기

작업이 없을 때 빈 입력창에서 Esc를 두 번 누르거나 `/rewind`를 입력합니다.
프롬프트를 고른 뒤 대화만, 파일만, 또는 둘 다 그 프롬프트 직전으로 되돌립니다.
프롬프트 내용은 입력창에 다시 나타나므로 고쳐서 보낼 수 있습니다.

모델은 그 뒤의 대화를 더 이상 보지 않습니다. 대신 아직 바뀐 채로 있는 파일과
실행한 명령을 안내받습니다. 파일은 `/undo`와 같은 방식으로 되돌립니다. 에이전트가
파일 도구로 바꾼 것만 대상이고, 다른 방법으로도 바뀐 파일이 있으면 먼저
묻습니다. 하위 에이전트가 아직 일하는 동안에는 되돌릴 수 없습니다.
**명령이 한 일은 되돌리지 않습니다.** 파일은 `/redo`로
한 프롬프트씩 다시 적용할 수 있지만, 대화는 다시 앞으로 갈 수 없습니다. 파일
선택지는 그 뒤에 바뀐 파일이 있고 변경 기록이 모두 남아 있을 때만 나옵니다.

되돌리는 중에 프로그램이 끝나면 파일을 원래 상태로 돌려놓습니다. 디스크가
연결되지 않은 경우처럼 그럴 수 없으면, 가능해질 때까지 그 세션에서는 작업을
시작하지 않습니다. 이때 `/undo`나 `healix session undo 이름 --leave-files`로
파일을 지금 상태로 둘 수 있습니다.

## 나만의 명령

Markdown 파일 하나가 명령 하나입니다. 설정 파일 옆 `commands/fix.md`는 어디서나
`/fix`로, 프로젝트의 `.healix/commands/`나 `.claude/commands/`에 두면 그
프로젝트에서만 쓸 수 있습니다. 본문의 `$ARGUMENTS`는 명령 뒤에 쓴 내용 전체,
`$1`부터 `$9`는 단어 하나씩입니다. `/commands`로 목록을 봅니다. 스킬도
`/스킬이름`으로 실행합니다. `/init`은 `AGENTS.md`를 작성하고, `/review`는 변경
내용에서 실수를 찾습니다. `/`나 `@`를 입력하면 명령과 파일 목록이 바로 뜨고, 계속 입력하면 좁혀집니다.
방향키로 고르고 Tab이나 Enter로 넣으며, Esc로 닫습니다.

## MCP 서버와 외부 에이전트(A2A)

```sh
healix mcp add files -- npx -y some-server --root .
healix mcp add tickets https://tickets.example/mcp --token env:TICKETS_TOKEN
healix mcp test tickets          # 연결해서 도구 목록 확인
healix mcp list

healix a2a add translator https://agents.example --token env:TRANSLATOR_TOKEN
healix a2a show translator       # 무엇을 할 수 있는지 확인
```

추가하면 다음 요청부터 사용합니다. `--scope project`를 붙이면 프로젝트의
`.mcp.json`에 저장합니다. 프로젝트에 들어 있던 서버는 승인하기 전에는 실행하지
않습니다. 대화에 안내가 나오면 `/mcp show 이름`으로 내용을 보고
`/mcp approve 이름`으로 승인하세요. 승인하면 그 프로그램이 내 권한으로
실행됩니다. 내용이 바뀌면 다시 묻습니다.

외부 에이전트에 보내는 메시지는 이 컴퓨터 밖으로 나가므로 보낼 때마다 먼저
묻습니다. 토큰은 값이 아니라 `env:이름`처럼 있는 곳만 적습니다.

## 업데이트

npm으로 설치했다면 새 버전을 스스로 찾아 알려 주고, 시작할 때 물어봅니다.

1. **지금 업데이트**: 설치한 뒤 하려던 작업을 이어서 시작합니다.
2. **나중에**(Enter): 하루 뒤에 다시 묻습니다. 그동안은 알림만 표시합니다.
3. **이 버전 건너뛰기**: 다음 버전이 나올 때까지 알리지 않습니다.

대화 중에는 `/update`로 설치하고 그 대화로 돌아올 수 있습니다. 묻지 않고 종료할
때 설치하게 하려면 `healix config set updates.mode auto`를 실행하세요.
`healix update`는 바로 설치하고, `healix update --restart`는 데몬도 새 버전으로
다시 시작합니다. 끄려면 `healix config set updates.mode off`를 실행하세요.

## 백그라운드 작업

```sh
healix daemon start
healix session create 백엔드 --cwd ~/프로젝트/api
healix run --session 백엔드 --background "파서 테스트를 추가해줘"
healix attach 백엔드             # Ctrl+B d 로 나오면 작업은 계속됩니다
healix dashboard
```

컴퓨터를 켜거나 로그인할 때 저절로 시작하고, 비정상 종료되면 다시 시작하게 하려면
`healix daemon start` 대신 서비스로 등록하세요. Linux는 systemd, macOS는 launchd,
Windows는 서비스 관리자를 씁니다.

```sh
healix service install           # macOS: 데스크톱에 로그인할 때 시작
healix service status
healix service stop
healix service uninstall         # 설정과 데이터는 남습니다
```

로그인하지 않아도 컴퓨터를 켤 때부터 동작해야 하면 시스템 전체 서비스로 등록하세요.
이때는 root만 바꿀 수 있는 프로그램이어야 하므로 npm이나 `~/.local`에 설치한 것은 쓸
수 없습니다. 압축을 푼 배포 파일에서 먼저 모두를 위해 설치하세요.

```sh
sudo sh install.sh --system
sudo /usr/local/bin/healix service install --system
```

다시 등록할 때 `--home`과 `--account`를 주지 않으면 지난번 값을 그대로 씁니다.

macOS에서는 launchd의 `PATH`에는 Homebrew가 없습니다. 필요한 변수는
`~/.healix/environment`에 `이름=값` 형식으로 한 줄씩 적으세요. API 키를 넣는다면 파일
권한을 600으로 하세요. 자세한 내용은 [설치 안내](../installation/README.md#as-a-service)에
있습니다.

## 감시와 보고서

```sh
healix monitor add 홈페이지 --http https://example.com/health --interval 30s
healix schedule add 아침보고 --cron "0 9 * * 1-5" --timezone Asia/Seoul --report daily
healix incident list
healix report daily
```

## 승인

변경하기 전에 정확한 작업 내용을 보여 주고 묻습니다. `y`는 한 번, `a`는 이
세션에서 같은 종류, `n`은 거부입니다. 모든 동작을 즉시 멈추려면
`healix policy pause`를 사용하세요.

## 인코딩

한글 경로와 UTF-8이 아닌 출력(CP949, EUC-KR)을 처리합니다. 자동 판별이 틀리면
`healix config set execution.encoding euc-kr`로 지정하세요. Windows에서는 Windows Terminal을
권장합니다.
