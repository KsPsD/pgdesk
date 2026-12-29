# pgdesk

PostgreSQL 스키마와 데이터를 읽기 전용으로 살펴보는 개인 도구. `--connection` 이 없으면 모의 데이터를 읽는다.

- `pgdesk.app`: Tauri 로 만든 맥 앱. 연결은 화면 왼쪽 위에서 고르고, 다음에도 그 연결로 열린다(프로덕션은 매번 고른다). `./app/build.sh` 가 `~/Applications` 에 만든다
- `pgdesk-ui`: 같은 화면을 브라우저로 본다 (출력된 주소로 연다)
- `pgdesk`: JSON 을 내는 CLI
- `pgdesk mcp`: 표준 입출력 MCP 서버

```sh
cargo install --path crates/agent   # pgdesk 명령

pgdesk tables
pgdesk describe demo customers
pgdesk browse demo customers --filter '{"column":"city","op":"eq","value":"가상시"}' --max-rows 20
pgdesk browse demo customers --after '[20]' --dry-run
echo 'select 1' | pgdesk sql
```

결과는 항상 `{"ok":true,"source":"demo","data":…}` 또는 `{"ok":false,"source":"demo","error":{"code","message"}}` 한 줄이다. 종료 코드는 `pgdesk --help` 에 있다.

## 실제 DB 연결

1. 읽기 전용 계정을 만든다. 슈퍼유저로는 접속을 거부한다.

   ```sql
   CREATE ROLE pgdesk_reader LOGIN PASSWORD '…';
   GRANT USAGE ON SCHEMA public TO pgdesk_reader;
   GRANT SELECT ON ALL TABLES IN SCHEMA public TO pgdesk_reader;
   ```

2. `~/.config/pgdesk/connections.json` 에 연결을 적는다. 비밀번호는 적을 수 없고, 비밀번호를 출력하는 명령을 적는다.

   ```json
   {
     "mydb": {
       "host": "db.example.com", "port": 5432, "dbname": "app", "user": "pgdesk_reader",
       "password_command": ["security", "find-generic-password", "-s", "pgdesk-mydb", "-w"]
     }
   }
   ```

   SSH 서버를 거치려면 `"ssh": "user@server"` 를 더한다. `host` 와 `port` 는 그 서버에서 본 주소다. `host` 가 `localhost` 면 인증서의 이름을 `"tls_name"` 에 적는다. 비밀번호를 묻지 않는 SSH 접속이 이미 돼 있어야 한다.

   프로덕션에는 `"production": true` 를 더한다. 쓰기나 관리 권한이 있는 계정이면 접속을 거부하고, 500행과 30초로 줄이고, 화면을 빨갛게 하고, CSV 저장을 숨긴다. 앱을 켤 때 저절로 열리지 않는다. CLI 와 MCP 는 `"agents": true` 까지 적어야 열린다.

   맥 앱에서 켜면 셸의 `PATH` 가 없으므로 Homebrew 명령은 전체 경로로 적는다.

   기본은 인증서까지 확인하는 TLS 다. 사설 CA 는 `"ca_file"`, 이 컴퓨터 안의 연결은 `"tls": "disable"` 을 쓴다.

3. `pgdesk --connection mydb tables`, `pgdesk-ui --connection mydb`, `pgdesk --connection mydb mcp`

## 화면

- 컬럼 이름을 누르면 정렬한다. 큰 테이블에서 인덱스를 못 쓰는 조회는 경고하고, 프로덕션에서는 실행 전에 묻는다
- 외래 키 옆의 ↗ 는 가리키는 행으로 간다. 셀을 누르면 그 값을 참조하는 테이블도 찾을 수 있다
- 프로덕션에서는 이름으로 보아 고객 정보 같은 컬럼을 가리고, 셀을 누르면 보여 준다
- ⌘K 테이블 열기, ⌘F 결과에서 찾기, SQL 에 이름 붙여 저장

## 확인

- `./check.sh`: 형식, 린트, 모의 데이터 시험 (앱까지 빌드하므로 맥에서 돌린다)
- `./check-postgres.sh`: 임시 PostgreSQL 컨테이너로 실제 서버 시험 (Docker 필요)

설계는 [docs/design.md](docs/design.md).
