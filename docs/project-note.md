---
status: 진행 중
updated: 2026-12-28
---

# pgdesk (개인 DB 도구)

> Obsidian `01_Projects` 에 옮길 노트. 등록된 vault 가 접근 금지된 AuxiliaryMemory 뿐이라 저장소에 뒀다.

코드: 맥 `~/Documents/pgdesk` (로컬 Git, 원격 없음). 빌드: devbox `~/Documents/pgdesk` (사본).

## 계획

- [x] 백엔드: 모델, 필터, 한도, 취소 (모의 데이터)
- [x] CLI 와 MCP
- [x] 로컬 웹 화면: 탐색, 필터, SQL, 취소
- [ ] PostgreSQL 어댑터와 읽기 전용 역할
- [ ] 접속 설정과 비밀 보관
- [ ] 컬럼 형식 확대, 정렬, 테이블이 많을 때의 목록

## 검증 (2026-12-28, devbox Linux)

- 린트 경고 없음, 테스트 40개 통과
- headless Chromium 에서 로그인, 필터, 다음 페이지, SQL 실행과 취소, 좁은 어두운 화면 확인

## 미검증

- 실제 PostgreSQL: 만들어진 SQL 을 서버에서 돌려 본 적이 없다
- macOS 빌드: 이 맥에 Rust 가 없다
- 실제 MCP 클라이언트(Claude Code 등) 연결
- 큰 스키마와 긴 셀에서의 화면 성능

## 필요한 결정

- `tokio-postgres` 와 TLS crate 내려받기
- 시험용 PostgreSQL (devbox 의 psql 은 클라이언트뿐)
- 맥에서 실행하려면 맥에 Rust 설치
