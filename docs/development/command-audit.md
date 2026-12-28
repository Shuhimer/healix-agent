# Command review

The test passes literal argument vectors to the built-in classifier and the
supervised policy in a fresh workspace. It never runs the commands. This table
does not reflect site rules or shell interpretation. The original result is
from main at 9968ddf. The last column gives the original class and rationale.
The six changed rows use only ordinary input operands for GNU
[cksum](https://www.gnu.org/software/coreutils/manual/html_node/cksum-invocation.html),
[b2sum](https://www.gnu.org/software/coreutils/manual/html_node/b2sum-invocation.html)
or [fold](https://www.gnu.org/software/coreutils/manual/html_node/fold-invocation.html).
Those invocations only read their inputs and print to standard output.
Across 179 cases, prompts decrease from 93 to 87. Builds and tests still ask.

The table is about words alone. In a session on Windows the place and the exact form of
`mkdir`, `touch`, `rm` and their counterparts in PowerShell and `cmd` count as well. What
runs there in `autonomous` and what asks is in
[ADR 78](../adr/0078-making-and-removing-files-on-windows.md); the cases are the tests in
`crates/agent/src/command/windows.rs` (words, on every system) and
`crates/agent/tests/windows.rs` (with the real shells, on Windows only).

Command | Before | After | Original reason
--- | --- | --- | ---
| git status | allow | allow | R1 git: read-only subcommand |
| git status --short | allow | allow | R1 git: read-only subcommand |
| git status -sb | allow | allow | R1 git: read-only subcommand |
| git log | allow | allow | R1 git: read-only subcommand |
| git log -1 | allow | allow | R1 git: read-only subcommand |
| git log --oneline | allow | allow | R1 git: read-only subcommand |
| git log --graph | allow | allow | R1 git: read-only subcommand |
| git log --stat | allow | allow | R1 git: read-only subcommand |
| git log --decorate | allow | allow | R1 git: read-only subcommand |
| git show HEAD | allow | allow | R1 git: read-only subcommand |
| git show --stat | allow | allow | R1 git: read-only subcommand |
| git diff | allow | allow | R1 git: read-only subcommand |
| git diff --stat | allow | allow | R1 git: read-only subcommand |
| git diff --cached | allow | allow | R1 git: read-only subcommand |
| git diff --check | allow | allow | R1 git: read-only subcommand |
| git diff --name-only | allow | allow | R1 git: read-only subcommand |
| git diff --numstat | allow | allow | R1 git: read-only subcommand |
| git diff --color | allow | allow | R1 git: read-only subcommand |
| git diff --word-diff | allow | allow | R1 git: read-only subcommand |
| git branch --list | allow | allow | R0 git: lists |
| git branch -a | allow | allow | R0 git: lists |
| git remote -v | allow | allow | R0 git: lists |
| git tag --list | allow | allow | R0 git: lists |
| git stash list | allow | allow | R0 git: lists |
| git worktree list | allow | allow | R0 git: lists |
| git blame README.md | allow | allow | R1 git: read-only subcommand |
| git ls-files | allow | allow | R1 git: read-only subcommand |
| git ls-files -z | allow | allow | R1 git: read-only subcommand |
| git ls-tree HEAD | allow | allow | R1 git: read-only subcommand |
| git rev-parse HEAD | allow | allow | R1 git: read-only subcommand |
| git rev-parse --show-toplevel | allow | allow | R1 git: read-only subcommand |
| git rev-list --count HEAD | allow | allow | R1 git: read-only subcommand |
| git shortlog -sn | allow | allow | R1 git: read-only subcommand |
| git grep TODO | allow | allow | R1 git: read-only subcommand |
| git describe --tags | allow | allow | R1 git: read-only subcommand |
| git check-ignore target | ask | ask | R3 git: changes the repository |
| git cat-file -p HEAD | allow | allow | R1 git: read-only subcommand |
| git show-ref | allow | allow | R1 git: read-only subcommand |
| git config --list | ask | ask | R3 git: changes the repository |
| git merge-base HEAD main | allow | allow | R1 git: read-only subcommand |
| git add README.md | ask | ask | R3 git: changes the repository |
| git commit -m change | ask | ask | R3 git: changes the repository |
| git push | ask | ask | R3 git: changes the repository |
| git fetch | ask | ask | R3 git: changes the repository |
| git pull | ask | ask | R3 git: changes the repository |
| git merge main | ask | ask | R3 git: changes the repository |
| git switch main | ask | ask | R3 git: changes the repository |
| git reset --hard | ask | ask | R3 git: changes the repository |
| git clean -fd | ask | ask | R3 git: changes the repository |
| git stash | ask | ask | R3 git: changes the repository |
| git tag build | ask | ask | R3 git: changes the repository |
| git branch new | ask | ask | R3 git: changes the repository |
| git remote add remote local | ask | ask | R3 git: changes the repository |
| git update-index README.md | ask | ask | R3 git: changes the repository |
| git diff --output=out | ask | ask | R3 git: --output is not known to be harmless |
| git log --ext-diff | ask | ask | R3 git: --ext-diff is not known to be harmless |
| git config user.name name | ask | ask | R3 git: changes the repository |
| cargo build | ask | ask | R3 cargo: not known to be read-only |
| cargo build --release | ask | ask | R3 cargo: not known to be read-only |
| cargo run | ask | ask | R3 cargo: not known to be read-only |
| cargo test | ask | ask | R3 cargo: not known to be read-only |
| cargo test --lib | ask | ask | R3 cargo: not known to be read-only |
| cargo test --workspace | ask | ask | R3 cargo: not known to be read-only |
| cargo check | ask | ask | R3 cargo: not known to be read-only |
| cargo check --all-targets | ask | ask | R3 cargo: not known to be read-only |
| cargo clippy | ask | ask | R3 cargo: not known to be read-only |
| cargo fmt | ask | ask | R3 cargo: not known to be read-only |
| cargo fmt --check | ask | ask | R3 cargo: not known to be read-only |
| cargo doc | ask | ask | R3 cargo: not known to be read-only |
| cargo update | ask | ask | R3 cargo: not known to be read-only |
| cargo install tool | ask | ask | R3 cargo: not known to be read-only |
| cargo publish | ask | ask | R3 cargo: not known to be read-only |
| cargo metadata | ask | ask | R3 cargo: not known to be read-only |
| cargo tree | ask | ask | R3 cargo: not known to be read-only |
| cargo clean | ask | ask | R3 cargo: not known to be read-only |
| cargo bench | ask | ask | R3 cargo: not known to be read-only |
| cargo add serde | ask | ask | R3 cargo: not known to be read-only |
| cargo remove serde | ask | ask | R3 cargo: not known to be read-only |
| cargo version | ask | ask | R3 cargo: not known to be read-only |
| npm test | ask | ask | R3 npm: not known to be read-only |
| npm run build | ask | ask | R3 npm: not known to be read-only |
| npm run lint | ask | ask | R3 npm: not known to be read-only |
| npm install | ask | ask | R3 npm: not known to be read-only |
| npm ci | ask | ask | R3 npm: not known to be read-only |
| npm publish | ask | ask | R3 npm: not known to be read-only |
| npm start | ask | ask | R3 npm: not known to be read-only |
| npm ls | ask | ask | R3 npm: not known to be read-only |
| npm view express | ask | ask | R3 npm: not known to be read-only |
| npm update | ask | ask | R3 npm: not known to be read-only |
| npm uninstall lib | ask | ask | R3 npm: not known to be read-only |
| pwd | allow | allow | R0 pwd: read-only |
| ls | allow | allow | R0 ls: read-only |
| ls -la | allow | allow | R0 ls: read-only |
| ls -lh | allow | allow | R0 ls: read-only |
| ls -R | allow | allow | R0 ls: read-only |
| cd src | allow | allow | R0 cd: read-only |
| cat README.md | allow | allow | R0 cat: read-only |
| cat Cargo.toml | allow | allow | R0 cat: read-only |
| head README.md | allow | allow | R0 head: read-only |
| tail README.md | allow | allow | R0 tail: read-only |
| head -n 20 Cargo.toml | allow | allow | R0 head: read-only |
| tail -n 20 output.log | allow | allow | R0 tail: read-only |
| wc -l README.md | allow | allow | R0 wc: read-only |
| stat README.md | allow | allow | R0 stat: read-only |
| df -h | allow | allow | R0 df: read-only |
| du -sh src | allow | allow | R0 du: read-only |
| free -m | allow | allow | R0 free: read-only |
| uname -a | allow | allow | R0 uname: read-only |
| uptime | allow | allow | R0 uptime: read-only |
| id | allow | allow | R0 id: read-only |
| whoami | allow | allow | R0 whoami: read-only |
| nproc | allow | allow | R0 nproc: read-only |
| lscpu | allow | allow | R0 lscpu: read-only |
| which git | allow | allow | R0 which: read-only |
| basename src/main.rs | allow | allow | R0 basename: read-only |
| dirname src/main.rs | allow | allow | R0 dirname: read-only |
| realpath README.md | allow | allow | R0 realpath: read-only |
| readlink current | allow | allow | R0 readlink: read-only |
| file README.md | allow | allow | R0 file: read-only |
| cmp a b | allow | allow | R0 cmp: read-only |
| diff -u a b | allow | allow | R0 diff: read-only |
| sort README.md | allow | allow | R0 sort: read-only |
| uniq README.md | allow | allow | R0 uniq: read-only |
| grep TODO README.md | allow | allow | R0 grep: read-only |
| grep -rn TODO src | allow | allow | R0 grep: read-only |
| rg TODO | allow | allow | R0 rg: read-only |
| rg --files | allow | allow | R0 rg: read-only |
| rg -n TODO src | allow | allow | R0 rg: read-only |
| rg -l TODO | allow | allow | R0 rg: read-only |
| find src -name main.rs | allow | allow | R0 find: read-only |
| tree src | allow | allow | R0 tree: read-only |
| tree -L 2 | allow | allow | R0 tree: read-only |
| ps aux | allow | allow | R0 ps: read-only |
| sha256sum Cargo.lock | allow | allow | R0 sha256sum: read-only |
| sha512sum README.md | allow | allow | R0 sha512sum: read-only |
| md5sum Cargo.toml | allow | allow | R0 md5sum: read-only |
| cksum README.md | ask | allow | R3 cksum: not known to be read-only |
| cksum Cargo.lock | ask | allow | R3 cksum: not known to be read-only |
| b2sum README.md | ask | allow | R3 b2sum: not known to be read-only |
| b2sum Cargo.lock | ask | allow | R3 b2sum: not known to be read-only |
| fold README.md | ask | allow | R3 fold: not known to be read-only |
| fold notes.txt | ask | allow | R3 fold: not known to be read-only |
| touch out | ask | ask | R2 touch: makes empty files |
| mkdir build | ask | ask | R2 mkdir: makes directories |
| cp a b | ask | ask | R3 cp: not known to be read-only |
| mv a b | ask | ask | R3 mv: not known to be read-only |
| rm out | ask | ask | R4 rm: high impact |
| rm -rf target | ask | ask | R4 rm: high impact |
| chmod +x test.sh | ask | ask | R3 chmod: not known to be read-only |
| ln -s a b | ask | ask | R3 ln: not known to be read-only |
| truncate -s 0 out | ask | ask | R3 truncate: not known to be read-only |
| tee out | ask | ask | R3 tee: not known to be read-only |
| sort -o out in | ask | ask | R3 sort: -o is not known to be harmless |
| sed -i s/a/b/ file | ask | ask | R3 sed: -i is not known to be harmless |
| find src -delete | ask | ask | R3 find: -delete acts on files |
| make | ask | ask | R3 make: not known to be read-only |
| make test | ask | ask | R3 make: not known to be read-only |
| cmake --build build | ask | ask | R3 cmake: not known to be read-only |
| pytest | ask | ask | R3 pytest: not known to be read-only |
| python test.py | ask | ask | R3 python: not known to be read-only |
| python -m pytest | ask | ask | R3 python: not known to be read-only |
| pip install pytest | ask | ask | R3 pip: not known to be read-only |
| node index.js | ask | ask | R3 node: not known to be read-only |
| yarn test | ask | ask | R3 yarn: not known to be read-only |
| pnpm build | ask | ask | R3 pnpm: not known to be read-only |
| go test ./... | ask | ask | R3 go: not known to be read-only |
| go build | ask | ask | R3 go: not known to be read-only |
| docker build . | ask | ask | R4 docker build: high impact |
| docker run alpine | ask | ask | R4 docker run: high impact |
| docker ps | allow | allow | R1 docker ps: read-only |
| kubectl get pods | allow | allow | R1 kubectl get: read-only |
| rustc --version | ask | ask | R3 rustc: not known to be read-only |
| rustfmt src/main.rs | ask | ask | R3 rustfmt: not known to be read-only |
| bash test.sh | ask | ask | R3 bash: not known to be read-only |
| sh build.sh | ask | ask | R3 sh: not known to be read-only |
| fold --unknown file | ask | ask | R3 fold: not known to be read-only |
| cksum --check list | ask | ask | R3 cksum: not known to be read-only |
| b2sum -c list | ask | ask | R3 b2sum: not known to be read-only |
| ./fold README.md | ask | ask | R3 ./fold is not in a system directory |
