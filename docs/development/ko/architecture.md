# 구조

[English](../../../ARCHITECTURE.md) · 내용이 다르면 영어 문서가 기준입니다.

프로그램 하나, 역할마다 프로세스 하나, SQLite 파일 하나입니다.

```text
 터미널     대시보드    healix run   원격 클라이언트
     \          |           |        ssh / kubectl exec
      \         |           |          | healix bridge --stdio
       +--------+-----------+----------+
                | JSON-RPC, 프로토콜은 하나 (crates/client)
       +--------v---------------------------------+
       | 세션 서버 (crates/server)                |
       | 세션, 작업, 이벤트, 승인, 권한 확인      |
       +----+-------------------+-----------------+
            |                   | 프롬프트
   +--------v--------+  +-------v----------------+
   | agent           |  | ops                    |
   | 루프, 도구,     |  | 모니터, 예약, 장애,    |
   | 정책, 컨텍스트  |  | 보고서 ...             |
   +---+-------+-----+  +-------+----------------+
       |       |                |
  providers  platform        storage (SQLite)
```

세션 서버는 데몬 안에서 돌고, 데몬이 없으면 명령 안에서 직접 돕니다. 화면은 그 차이를
모릅니다. 언제나 같은 [프로토콜](../../architecture/protocol.md)을 쓰는 클라이언트입니다.

## 크레이트

| 크레이트 | 맡은 일 | 하지 않는 일 |
| --- | --- | --- |
| `core` | 설정, 경로, 언어, 비밀 값 가리기와 참조 | 네트워크와 데이터베이스 접근 |
| `storage` | 데이터베이스, 마이그레이션, 감사 기록, 승인, 잠금, 백업 | 업무 규칙을 아는 것 |
| `platform` | 프로세스, 셸, 터미널, IPC, 서비스, 컴퓨터 상태 | 다른 크레이트가 이를 건너뛰고 `cfg(windows)`를 쓰면 안 됨 |
| `providers` | 모델 API, 스트리밍, 재시도, 대체 모델, mock | 도구나 정책을 보는 것 |
| `agent` | 루프, 도구, 정책, 컨텍스트, 스킬, MCP, 기억, 서브에이전트 | 터미널과 직접 대화 |
| `client` | 프로토콜, 연결 방식, 재연결 | 서버 로직 |
| `server` | 세션, 작업, 이벤트, 제어권, 작업 공간, 권한 확인 | 화면 그리기 |
| `ops` | 모니터, 예약, 장애, 복구 조치, 알림, 보고서, 학습 | 모델이 있어야만 동작하는 것 |
| `tui` | 대시보드의 상태와 그리기 | 데몬이 할 결정을 대신하는 것 |
| `app` | 명령줄, 대화 화면, 데몬과 서비스의 시작점 | |

의존은 아래쪽으로만 향합니다. `app` → `tui`, `server` → `client`, `ops` → `agent` →
`providers`, `platform`, `storage` → `core`. `storage`는 `platform`도 씁니다. `client`는 `platform`과 `core`만, `tui`는 이
셋만 압니다. 그래서 화면은 프로토콜을 거치지 않고는 에이전트에 닿을 수 없습니다.

## 어디를 보면 되나

| 고치려는 것 | 시작할 곳 |
| --- | --- |
| 명령줄과 명령의 동작 | `crates/app/src/cli.rs`, `ops.rs`(세션), `local.rs`(이 컴퓨터의 설치) |
| 터미널 대화 화면 | `crates/app/src/chat/mod.rs`, `events.rs`(실시간 이벤트, 재생, 놓친 작업 종료 확인) |
| 웹 대화 기록 | `web/feed.js`(화면별 기록), `web/app.js`(표시와 연결) |
| 첫 설정, 다른 에이전트의 설정 가져오기 | `crates/app/src/init.rs`, `import.rs`, `crates/core/src/foreign.rs` |
| 대시보드 | `crates/tui/src/app.rs`(상태), `draw.rs`(그리기), `sync.rs`(호스트의 데이터) |
| 프로토콜의 메서드와 호출 권한 | `crates/server/src/rpc.rs`, `rpc/control.rs`(제어권과 승인), `rpc/subscribe.rs`(참여와 재생) |
| 작업의 대기, 시작, 복구 | `crates/server/src/tasks.rs`, `tasks/events.rs`(작업 이벤트와 질문) |
| 모델과 주고받는 루프 | `crates/agent/src/runtime.rs`, `runtime/calls.rs`(도구 일괄 실행과 사용자 셸 명령) |
| 실행해도 되는지의 판단 | `crates/agent/src/policy.rs`, `command.rs`(명령 분석), `grants.rs`(사전 승인), `hooks.rs` |
| 도구 | `crates/agent/src/tools`, `crates/ops/src/tools.rs` |
| 모델에 보내는 내용 | `crates/agent/src/prompt.rs`, `context.rs` |
| 모델 서비스 | `crates/providers/src/router.rs`, 프로토콜마다 파일 하나 |
| 모니터, 장애, 예약, 보고서 | `crates/ops/src` |
| 설정 | `crates/core/src/settings.rs`(Claude Code 형식), `config.rs`(`healix` 부분) |
| 문구 | `crates/core/locales` |
| 테이블 | `crates/storage/src/migrations` |
| 빌드, 검사, 패키지 | `xtask/src` |

## 프롬프트가 처리되는 과정

1. 클라이언트가 요청 번호와 함께 `task.submit`을 보냅니다. 서버는 작업을 저장하고
   답합니다. 같은 요청을 다시 보내면 같은 답이 옵니다.
2. 세션이 비어 있고, 앞선 작업이 끝났고, 자리가 있으면 작업을 시작합니다. 한 세션은
   한 번에 작업 하나만 합니다.
3. 에이전트 루프가 모델에 묻고, 도구 호출마다 위험을 평가합니다. 정책이 실행, 거절,
   사람에게 묻기 중 하나로 정합니다. 묻는 경우에는 정책이 허락하는 범위에서 사전 승인이나
   훅이 대신 답할 수 있습니다. 호출을 실행하고 단계마다 체크포인트를 저장합니다. 세션을
   제어하는 클라이언트가 없으면 끝내기 전에 요청과 비교하게 합니다
   ([ADR 74](../../adr/0074-a-check-before-the-end.md)).
4. 일어난 일은 모두 번호가 붙은 이벤트로 데이터베이스에 남습니다. 구독자는 자기 속도로
   읽고, 연결이 끊기면 마지막으로 본 번호부터 이어서 읽습니다.

## 비정상 종료 뒤

돌고 있던 작업은 주인이 없는 것으로 찾아냅니다. 하던 단계가 읽기뿐이었다면 다시
합니다. 무언가 바꿨을 수도 있다면 `interrupted`로 멈추고 무엇이 불확실한지 알려
줍니다. 사람이나 에이전트가 먼저 살펴봅니다. 비정상 종료 뒤 한 작업을 세 번 복구하면
그 작업은 사람을 기다립니다. 정상적인 재시작이나 일시 중지는 횟수에 넣지 않습니다.
데몬이 10분 안에 네 번 죽으면 아무것도 저절로 시작하지 않고(안전 모드), 감시가 꺼졌다는
알림만 보냅니다. 클라이언트의 요청을 처리하다가 죽었고 안전하게 반복할 수 없는 요청이면
다시 실행하지 않고 결과를 알 수 없다고 답합니다
([ADR 61](../../adr/0061-working-unattended.md)).

## 데이터

`healix.db`(WAL)입니다. 파일 하나에 데몬은 정확히 하나이고, 잠금 파일로 지킵니다.
데몬 없이 실행한 명령이 옆에서 같이 돌 수는 있지만, 두 프로세스가 같은 세션을 돌리지는
않습니다. 큰 출력은 `artifacts/`에 파일로 둡니다. 시각은 UTC입니다. 스키마 변경은
`crates/storage/src/migrations`의 번호 붙은 SQL 파일이고 앞으로만 갑니다.

왜 이렇게 만들었는지는 [결정 기록](../../../DECISIONS.md)(영어)에 있습니다.

새 메시지 본문은 기본적으로 `data/sessions` 아래 세션별 JSONL 파일에 기록합니다.
SQLite는 커밋한 바이트 범위, 순서, 되감기 상태를 관리합니다. 요약과 단축된 문맥,
작업과 이벤트에도 대화 내용이 남을 수 있어 DB와 파일을 함께 보호해야 합니다.
기존 DB의 메시지는 그대로 읽을 수 있습니다. JSONL 파일만으로 대화 순서를 복구할
수 없으므로 `healix data backup`으로 백업합니다. 백업에는 참조된 본문이 포함됩니다.

데몬을 중지한 상태에서 다음 명령으로 기존 기록을 옮길 수 있습니다.

- `healix data transcripts compacted`는 압축으로 비활성화된 본문만 옮깁니다.
- `healix data transcripts files`는 기존 본문 전체를 옮기고 새 메시지도 파일에 씁니다.
- `healix data transcripts inline`은 본문 전체를 SQLite로 되돌리고 이후에도 DB에 씁니다.
  DB 스키마 버전은 유지됩니다.

변환 중에는 다른 쓰기가 대기합니다. 변환 후 `healix data check`로 무결성을 확인합니다.
삭제 중 남은 파일은 `healix data prune` 실행 시 정리를 재시도합니다. 이 명령은 설정된
보존 기간이 지난 데이터도 삭제합니다.
