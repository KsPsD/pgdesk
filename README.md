# pgdesk

PostgreSQL 스키마와 데이터를 읽기 전용으로 살펴보는 개인 도구. **지금은 모의 데이터만 읽는다.** 실제 DB 어댑터는 아직 없다.

- `pgdesk-ui`: 로컬 브라우저 화면 (`cargo run -p pgdesk-ui`, 출력된 주소로 연다)
- `pgdesk`: JSON 을 내는 CLI
- `pgdesk mcp`: 표준 입출력 MCP 서버

```sh
pgdesk tables
pgdesk describe demo customers
pgdesk browse demo customers --filter '{"column":"city","op":"eq","value":"가상시"}' --max-rows 20
pgdesk browse demo customers --after '[20]' --dry-run
echo 'select 1' | pgdesk sql
```

결과는 항상 `{"ok":true,"source":"demo","data":…}` 또는 `{"ok":false,"source":"demo","error":{"code","message"}}` 한 줄이다. 종료 코드는 `pgdesk --help` 에 있다.

확인: `./check.sh` (캐시된 crate 만 쓴다). 설계는 [docs/design.md](docs/design.md), 진행 기록은 [docs/project-note.md](docs/project-note.md).
