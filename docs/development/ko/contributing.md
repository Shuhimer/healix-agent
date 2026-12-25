# 개발 참여 방법

[English](../../../CONTRIBUTING.md) · 내용이 다르면 영어 문서가 기준입니다.

HEALIX를 고치는 모든 사람을 위한 문서입니다. 직접 코딩하든 AI 에이전트를 쓰든 규칙은
같습니다. 에이전트에만 필요한 내용은 [AGENTS.md](../../../AGENTS.md)에 있습니다.

## 첫날

1. [rustup](https://rustup.rs)으로 Rust를 설치하고, git과 C 컴파일러를 준비합니다. Linux는
   `gcc`나 `clang`, macOS는 `xcode-select --install`, Windows는 MSVC 빌드 도구입니다.
   `rust-toolchain.toml`에 적힌 Rust 버전은 rustup이 알아서 설치합니다.
2. 소스를 받고 도구를 확인합니다.

   ```sh
   git clone https://github.com/Shuhimer/healix-agent
   cd healix-agent
   cargo xtask bootstrap     # 빠진 도구를 알려 주고 의존성을 받음
   cargo build -p healix     # target/debug/healix
   ```

3. [모델 없이 실행](development.md#모델-없이-실행)해 봅니다. API 키가 필요 없습니다.
4. [구조](architecture.md)를 읽고, [개발 안내](development.md)에서 필요한 부분을 봅니다.

## 아이디어에서 main까지

1. **무엇을 할지 알립니다.** 작은 수정이 아니라면 이슈를 만들거나 기존 이슈를 맡아서,
   같은 일을 두 사람이 하지 않게 합니다. 큰 변경은 시작하기 전에 이슈에서 무엇을
   원하는지 합의합니다. 할 일 후보는 [ROADMAP.md](../../../ROADMAP.md)에 있습니다.
2. 최신 `main`에서 **브랜치를 만듭니다.** 이름은 `feature/…`, `fix/…`, `docs/…`로 합니다.
   아무도 `main`에 직접 푸시하지 않습니다. 쓰기 권한이 없으면 포크에서 작업합니다.
3. **테스트와 함께 고칩니다.** 그 변경이 없으면 실패하는 테스트여야 합니다.
4. 푸시하기 전에 **`cargo xtask verify`를 실행합니다.** 작업 중에는
   [관련된 테스트만](../../../TESTING.md#which-tests) 돌려도 됩니다.
5. **PR을 엽니다.** 끝나지 않았으면 초안(draft)으로 엽니다. PR 하나에는 주제 하나만 담습니다.
   양식에 무엇을 테스트했고 무엇을 하지 않았는지 적습니다. 한국어로 써도 됩니다.
6. **CI가 통과하고 다른 사람 한 명이 승인해야 합니다.** AI 에이전트의 승인은 세지 않습니다.
   에이전트에게 일을 시킨 사람이 그 결과의 작성자이므로, 본인이 승인할 수 없습니다.

   **지금은 GitHub 계정을 하나만 씁니다.** GitHub에서는 자기 PR을 승인할 수 없으므로, 두 번째
   계정이 생길 때까지는 CI가 통과하면 저장소 주인이 내용을 읽고 합칩니다. 승인만 빠지고
   나머지 규칙은 그대로입니다.
7. **Squash and merge로 합칩니다.** PR 제목이 `main`의 커밋 제목이 되므로, "Show the
   branch in the status line"처럼 무엇이 바뀌는지 영어로 씁니다. 합친 브랜치는 지웁니다.

그사이 `main`이 앞서 나갔다면 `main`을 내 브랜치에 합칩니다. 다른 사람이 이미 본
브랜치의 이력은 고쳐 쓰지 않습니다.

## PR에 함께 들어가야 하는 것

| 바꾼 것 | 함께 고칠 것 |
| --- | --- |
| 사용자가 알아차리는 것 | [CHANGELOG.md](../../../CHANGELOG.md)의 `[Unreleased]`에 한 줄, 두 언어의 [사용자 안내](../../user-guide/ko.md) |
| 화면에 나오는 문구 | `crates/core/locales`의 두 파일 모두 |
| 데이터베이스 | `crates/storage/src/migrations`에 새 파일. 릴리스된 파일은 고치지 않음 |
| 프로토콜 | [protocol.md](../../architecture/protocol.md) |
| 나중에 누군가 이유를 물을 결정 | `docs/adr`에 파일 하나, [DECISIONS.md](../../../DECISIONS.md)에 한 줄 |
| 계획된 작업 | 해당 [작업 항목](../../../.harness/README.md)과 확인한 근거 |
| `CONTRIBUTING.md`, `ARCHITECTURE.md`, 개발 안내 | 이 폴더(`docs/development/ko`)의 한국어판 |

`PROGRESS.md`와 `.harness/state/current.json`은 PR마다 고치지 않고 릴리스할 때 고칩니다.

마이그레이션, 결정 기록, 작업 항목의 **번호**는 `main`에서 비어 있는 다음 번호를 씁니다.
같은 번호가 먼저 합쳐졌다면 나중 사람이 자기 번호를 바꿉니다.

**언어.** 소스 주석, 커밋 제목, PR 제목은 영어로 씁니다. 이슈, PR 본문, 리뷰는 한국어로 써도
됩니다.

## 리뷰할 때

취향이 아니라 잘못될 수 있는 것을 봅니다. 모양은 포매터와 Clippy가 이미 정했습니다.
특히 다음을 확인합니다.

- 변경이 없으면 새 테스트가 실패하는가? 테스트나 완료 기준을 약하게 만들지 않았는가?
- 모델, 프로그램, 다른 컴퓨터에서 온 글이 무언가를 허락할 수 있는가?
- 비밀 값이 로그, 이벤트, 내보내기, 오류 메시지에 나올 수 있는가?
- Windows에서는? 비정상 종료 뒤에는? 옛 버전의 클라이언트나 데몬과는?
- 실행하지 않은 것을 확인했다고 적지 않았는가?

권한, 비밀 값, 프로토콜, 마이그레이션, 워크플로를 바꾸는 PR은 그 부분을 아는 사람이 봅니다.

## CI

PR마다 돌아갑니다. 형식, 린트, Linux·macOS·Windows의 모든 테스트, 패키지, SSH,
Kubernetes를 확인하고 25분쯤 걸립니다.

- 통과할 때까지 다시 돌리지 않습니다. 로그를 읽으세요. 가끔 실패하는 테스트는 테스트나
  프로그램에 잘못이 있다는 뜻입니다.
- **macOS:** GitHub에 빈 장비가 없으면 15분쯤 뒤 작업이 취소됩니다. 한 번만 다시
  돌립니다. 그래도 장비가 없으면 macOS 없이 합치고 PR에 그렇게 적습니다. macOS에서
  실제로 돌다가 실패한 것은 다른 실패와 똑같이 다룹니다.

## 하지 않는 것

- 통과시키려고 테스트를 약하게 하거나 건너뛰기
- 키, 토큰, 실제 데이터를 커밋하거나 이슈에 쓰기. 이 저장소는 공개되어 있습니다.
- 실제 운영 시스템으로 테스트하기
- [관리자](../maintainers.md)가 아닌 사람이 릴리스 공개하기

보안 문제는 공개된 곳에 올리지 말고 [SECURITY.md](../../../SECURITY.md#reporting)를 따릅니다.
기여한 코드에는 [Apache-2.0](../../../LICENSE) 라이선스가 적용됩니다.
