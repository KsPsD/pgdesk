"use strict";
const $ = (selector) => document.querySelector(selector);

$("#nav-search").addEventListener("input", (event) => {
  const want = event.target.value.toLowerCase();
  for (const item of document.querySelectorAll("nav li")) {
    item.hidden = !item.textContent.toLowerCase().includes(want);
  }
});

$("#source").addEventListener("change", async (event) => {
  const body = new URLSearchParams({ source: event.target.value });
  const error = await fetch("/source", { method: "POST", body }).then(
    (r) => (r.ok ? "" : r.text()),
    () => "pgdesk 서버에 연결하지 못했습니다",
  );
  if (error) $("#source-error").textContent = error;
  else location.href = "/";
});

const filters = $("#filters");
if (filters) {
  // NULL 조건에는 값이 없다. 이름을 남겨야 줄이 어긋나지 않으므로 readOnly 로 둔다.
  const sync = (row) => {
    const input = row.querySelector("[name=v]");
    input.readOnly = row.querySelector("[name=o]").value.endsWith("null");
    if (input.readOnly) input.value = "";
  };
  filters.addEventListener("change", (event) => {
    const row = event.target.closest(".filter");
    if (row) sync(row);
  });
  filters.addEventListener("click", (event) => {
    if (event.target.matches(".remove")) event.target.closest(".filter").remove();
  });
  $("#add-filter").addEventListener("click", () => {
    $("#filter-rows").append($("#filter-template").content.cloneNode(true));
    $("#filter-rows").lastElementChild.querySelector("select").focus();
  });
  document.querySelectorAll("#filter-rows .filter").forEach(sync);
}

const form = $("#sql-form");
if (form) {
  const [run, cancel, status, result] = ["#run", "#cancel", "#sql-status", "#sql-result"].map($);
  let op = null;
  let aborter = null;
  const post = (url, fields, signal) =>
    fetch(url, { method: "POST", body: new URLSearchParams(fields), signal });

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (op) return;
    op = crypto.randomUUID();
    aborter = new AbortController();
    run.disabled = true;
    cancel.disabled = false;
    status.textContent = "실행 중";
    result.replaceChildren();
    try {
      const response = await post("/sql/run", [...new FormData(form), ["op", op]], aborter.signal);
      // 서버가 값을 이스케이프해 만든 조각이다.
      result.innerHTML = await response.text();
      status.textContent = "";
    } catch {
      status.textContent = aborter.signal.aborted
        ? "연결을 끊어 취소를 요청했습니다"
        : "pgdesk 서버에 연결하지 못했습니다";
    } finally {
      op = null;
      run.disabled = false;
      cancel.disabled = true;
    }
  });
  cancel.addEventListener("click", async () => {
    const target = aborter;
    cancel.disabled = true;
    status.textContent = "취소하는 중";
    const accepted = await post("/sql/cancel", { op }).then((r) => r.ok, () => false);
    // 이미 끝났으면 아무 일도 없고, 등록 전이었으면 연결을 끊어 취소한다.
    if (!accepted) target.abort();
  });
  form.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) form.requestSubmit();
  });
}
