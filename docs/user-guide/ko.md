# 한국어 안내

HEALIX는 터미널에서 코드를 고치고 시스템을 살피는 에이전트입니다. 실행 파일
하나로 동작하며, 데몬을 켜 두면 터미널을 닫아도 작업이 계속됩니다.

```sh
healix init --language ko        # 한국어 화면으로 설정
healix                           # 현재 디렉터리에서 대화 시작
healix run "빌드가 왜 실패하는지 알려줘"
```

화면 언어와 대화 언어는 따로 정합니다. `language`가 `auto`이면 입력한
언어로 답합니다.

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
    "language": { "interface": "ko", "notification": "ko", "report": "ko" },
    "providers": {
      "claude": { "kind": "anthropic", "api_key": "env:ANTHROPIC_API_KEY" }
    }
  }
}
```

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

## 이전 세션

`healix resume` 또는 대화 중 `/history`로 목록을 엽니다. 입력하면 검색되고,
Enter는 열기, Ctrl+R은 제목 변경, Ctrl+B는 브랜치 생성, Ctrl+X는 보관,
Ctrl+D는 삭제입니다. 제목은 최근 프롬프트와 응답 5건을 모델이 요약해 짓고,
직접 바꾼 제목은 그대로 둡니다.

## 긴 대화 줄이기

`/compact`는 오래된 부분을 요약으로 바꿉니다. `/compact 데이터베이스 변경 위주로`
처럼 관점을 적을 수 있고, `/compact show`로 모델이 기억하는 내용을 보고
`/compact edit`로 직접 고칩니다. 세션을 넘어 남는 기억은 `/memory add 내용`,
`/memory edit ID`, `/memory delete ID`로 관리합니다.

모델 서버가 응답하지 않으면 간격을 늘려 가며 최대 10번 다시 시도합니다.

## 업데이트

npm으로 설치했다면 새 버전을 스스로 찾아 프로그램을 종료할 때 설치합니다.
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
