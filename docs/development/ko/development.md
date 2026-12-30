# 개발 안내

[English](../README.md) · 내용이 다르면 영어 문서가 기준입니다.

코드를 고치는 방법입니다. 변경이 `main`에 들어가는 과정은
[개발 참여 방법](contributing.md)에, 부분들이 어떻게 맞물리는지는
[구조](architecture.md)에 있습니다.

[에이전트와 병렬로 작업하기](../parallel-work.md) · [관리자용](../maintainers.md) (영어)

## 모델 없이 실행

`mock` 제공자는 대본대로 답합니다. 빈 디렉터리에 파일 두 개를 만들고,
아래의 `/path`를 모두 그 디렉터리로 바꿉니다.

`settings.json`

```json
{
  "model": "mock/mock",
  "healix": {
    "providers": { "mock": { "kind": "mock", "models": ["mock"], "script": "/path/script.json" } }
  }
}
```

`script.json`

```json
[{"when": "slow", "step": 0, "text": "Working", "delay_ms": 2000, "tool_calls": [{"name": "glob", "arguments": {"pattern": "*"}}]},
 {"when": "slow", "step": 1, "text": "Done"},
 {"when": "", "text": "Hello"}]
```

`when`은 마지막 프롬프트에서 찾는 말이고, `step`은 그 차례에서 몇 번째 모델 호출인지입니다.

```sh
export HEALIX_HOME=/path          # 내가 쓰는 설치와 섞이지 않게 함
target/debug/healix run hi        # Hello
target/debug/healix               # 대화
target/debug/healix dashboard
```

실제 모델을 쓸 때도 `HEALIX_HOME`을 따로 두세요. 새 버전이 데이터베이스를 바꾸면
옛 버전은 그 데이터베이스를 열지 않습니다.

## 실제 모델로 확인

CI는 정해진 답변만 사용합니다. `cargo xtask test-models`는 실제 모델에 작은 작업 네 가지(찾아보기, 패키지 작성,
오류 수정, 거절된 뒤 계속하기)를 임시 폴더에서 시키고, 모델의 말이 아니라 남은 파일로 판정합니다.

```sh
cargo xtask test-models --settings my-settings.json --runs 3 \
  --compare .harness/evidence/models/0.1.6-deepseek-v4.1-flash-1214.json --out now.json
```

- 설정에서는 `model`과 `healix.providers`만 사용합니다. 키는 `env:NAME`으로 적으세요. 설정은 임시 폴더에 복사했다가
  끝나면 지우지만, 명령을 강제로 종료하면 남습니다.
- 비용이 들고, 모델이 작성한 코드가 이 컴퓨터에서 내 권한으로 실행됩니다. `verify`와 CI에는 들어 있지 않습니다.
- `--program`으로 이전 릴리스 같은 다른 실행 파일을 지정할 수 있습니다. `python3`이 필요합니다.
- 모델의 답은 매번 다릅니다. 같은 모델로 여러 번 돌려 비교하고, 실패하면 프로그램 문제로 단정하기 전에
  이유를 확인하세요. 릴리스별 결과는 `.harness/evidence/models`에 있습니다.

### 한 세션에서 기억 유지 확인

`cargo xtask test-models --settings my-settings.json --endurance-turns 20 --out recall.json`
으로 유료 모델의 기억 유지 시험만 실행합니다. 2~100턴을 지정하고 `--runs`와
`--only`는 함께 쓰지 않습니다. 임시 데몬의 읽기 전용 세션에서 자동 제목 생성을
끄고 턴당 모델 단계를 하나로 제한합니다. 첫 프롬프트에만 제시한 문구와 현재
턴 번호를 답해야 합니다. 오답, 세션 변경, 작업 ID 중복, 저장 미완료, 명령 실패가
발생하면 재전송 없이 중단합니다. 턴마다 제한 시간은 10분입니다.

JSON에서 턴별 응답 시간과 사용량을 비교합니다. 응답 시간에서 지표 수집 시간은
제외합니다. 제공자가 사용량을 보고하지 않아도 0으로 표시될 수 있습니다.
보고서에 응답 본문은 남기지 않습니다. 키는 환경 변수로 참조하고 대화가 길어질
때 드는 비용을 고려하세요. 모델 자체도 오답의 원인일 수 있습니다. 도구의 정확도나
여러 날 연속 운영은 별도로 확인해야 합니다.

## 오류 찾기

- `-v`를 붙이면 터미널에 더 자세히, `-vv`는 전부 나옵니다. 데몬은 `$HEALIX_HOME/logs`에
  기록하고 `healix logs`로 봅니다.
- `healix events`는 세션에서 일어난 일을 단계별로 보여 줍니다.
- `healix daemon run --foreground`는 데몬을 현재 터미널에서 돌리고 로그를 보여 줍니다.
- `healix doctor`는 설치 상태를 점검합니다.
- 코드를 고친 뒤에는 `healix daemon restart`를 하세요. 돌고 있는 데몬은 옛 프로그램입니다.

## 도구 추가

1. `crates/agent/src/tools`나 `crates/ops/src/tools.rs`에
   `Tool::new(category, name, description, schema)`를 만듭니다.
2. `assess`는 호출이 무엇을 할지 말합니다. 위험 등급, 읽고 쓰는 경로, 사람이 판단할 수
   있는 요약입니다. 확실하지 않으면 높은 위험으로 둡니다. 실행 여부는 `policy.rs`만 정합니다.
3. 에이전트 루프를 거치는 테스트를 `crates/agent/tests/loop.rs`에 씁니다. `crates/agent`
   도구의 형식은 거기 있는 테스트가 확인합니다. `ops`와 `server`의 도구에는 그런 테스트가 없습니다.

## 프로토콜에 요청 추가

1. `crates/server/src/rpc.rs`에 메서드를 만들고, 같은 파일의 `access`에 권한(`Read` 또는
   `Write`)을 적습니다. 권한이 없는 메서드는 없는 것과 같습니다.
2. 명령은 `crates/app`에, 대시보드에 필요한 것은 `crates/tui`에 넣습니다.
3. 무언가를 바꾸면 새 상태를 담은 이벤트를 내보내야 합니다.
4. [protocol.md](../../architecture/protocol.md)를 고칩니다. 클라이언트와 데몬은 따로
   업데이트되므로, 그 메서드를 아직 모르는 데몬과도 클라이언트가 동작해야 합니다.

## 명령 추가

1. 문법은 `crates/app/src/cli.rs`입니다. 세션에 대한 명령은 `Op`에 넣으면 로컬과 원격
   데몬에서 모두 동작합니다.
2. 동작은 `Op`이면 `ops.rs`, 이 컴퓨터의 설치에 대한 것이면 `local.rs`입니다.
3. 대화 안의 명령(`/이름`)은 `crates/app/src/chat`에 있습니다.
4. 한국어 도움말도 씁니다. `crates/core/locales`의 두 파일에 `help.`과 영어 문장을 키로
   넣습니다. 빠진 것은 테스트가 알려 줍니다.

## 문구 추가

`crates/core/locales/en.toml`과 `ko.toml`에 같은 키로 넣고, 코드에는 키만 씁니다. 데몬의
오류는 영어 문장과 키로 전달되고 클라이언트가 번역합니다. 소스 주석은 영어로 씁니다.

## 데이터베이스 변경

1. `crates/storage/src/migrations/NNN_name.sql`을 만들고 `crates/storage/src/lib.rs`의
   `MIGRATIONS`에 넣습니다. 앞으로만 갑니다.
2. 릴리스에 들어간 파일은 고치지 않습니다. 사용자의 데이터베이스에서 이미 실행됐습니다.
3. 마이그레이션 전 백업은 저절로 만들어집니다.

## 모델 제공자 추가

대부분의 서비스는 설정만으로 `openai-compatible`로 쓸 수 있습니다. 프로토콜이 다르면
`crates/providers`에 어댑터를 만들고, 로컬 서버를 상대로 한 테스트를
`crates/providers/tests/wire.rs`에 씁니다. 보내는 내용의 순서가 서비스의 KV 캐시에 영향을
주므로 [ADR 45](../../adr/0045-requests-that-a-cache-can-reuse.md)를 먼저 읽으세요.

## 언어 추가

`crates/core/locales/en.toml`을 복사하고 `crates/core/src/i18n.rs`의 `Lang`과 테이블에
추가합니다.

## 다른 운영체제

- 운영체제마다 다른 코드는 `crates/platform`에 둡니다.
- `cargo xtask lint --target x86_64-pc-windows-gnu`로 Linux에서 Windows 코드의 잘못을
  대부분 찾을 수 있습니다(`rustup target add x86_64-pc-windows-gnu`와 mingw-w64 필요).
  실제로 동작하는지는 CI나 Windows에서만 알 수 있습니다.
