# 한국어 안내

HEALIX는 터미널에서 코드를 고치고 시스템을 살피는 에이전트입니다. 실행 파일
하나로 동작하며, 데몬을 켜 두면 터미널을 닫아도 작업이 계속됩니다.

```sh
healix init --language ko        # 한국어 화면으로 설정
healix                           # 현재 디렉터리에서 대화 시작
healix run "빌드가 왜 실패하는지 알려줘"
```

화면 언어와 대화 언어는 따로 정합니다. `conversation = "auto"`이면 입력한
언어로 답합니다.

```toml
[language]
interface = "ko"
conversation = "auto"
notification = "ko"
report = "ko"
```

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
`[execution] encoding = "euc-kr"`로 지정하세요. Windows에서는 Windows Terminal을
권장합니다.
