# pgdesk

PostgreSQL 스키마와 데이터를 읽기 전용으로 살펴보는 개인 도구. `--connection` 이 없으면 모의 데이터를 읽는다.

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

   기본은 인증서까지 확인하는 TLS 다. 사설 CA 는 `"ca_file"`, 이 컴퓨터 안의 연결은 `"tls": "disable"` 을 쓴다.

3. `pgdesk --connection mydb tables`, `pgdesk-ui --connection mydb`, `pgdesk --connection mydb mcp`

## 확인

- `./check.sh`: 형식, 린트, 모의 데이터 시험
- `./check-postgres.sh`: 임시 PostgreSQL 컨테이너로 실제 서버 시험 (Docker 필요)

설계는 [docs/design.md](docs/design.md).
