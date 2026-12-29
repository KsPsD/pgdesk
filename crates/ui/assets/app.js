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

// 필터 값이 주소와 브라우저 기록에 남지 않게 번호로 바꿔 연다.
const openView = async (path, fields) => {
  const body = new URLSearchParams({ path, query: new URLSearchParams(fields).toString() });
  const response = await fetch("/view", { method: "POST", body });
  if (response.ok) location.href = await response.text();
};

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
  filters.addEventListener("submit", (event) => {
    event.preventDefault();
    openView(filters.getAttribute("action"), new FormData(filters));
  });
  document.addEventListener("click", (event) => {
    const sort = event.target.closest("button.sort, button.unsort");
    if (!sort) return;
    const next = sort.dataset.next ?? "";
    filters.elements.namedItem("s").value = next && sort.closest("th").dataset.name;
    filters.elements.namedItem("d").value = next;
    filters.requestSubmit();
  });
  $("#columns").addEventListener("change", (event) => {
    const boxes = [...$("#columns").querySelectorAll("input")];
    const table = $(".grid table");
    const at = [...(table?.tHead.rows[0].cells ?? [])].findIndex((th) => th.dataset.name === event.target.value);
    if (at >= 0) for (const row of table.rows) row.cells[at].hidden = !event.target.checked;
    const hidden = boxes.filter((box) => !box.checked).map((box) => box.value);
    $("#columns summary").textContent = "컬럼 고르기" + (hidden.length ? ` · ${hidden.length}개 숨김` : "");
    const fields = { source: $("#source").value, path: filters.getAttribute("action"), hidden: JSON.stringify(hidden) };
    fetch("/columns", { method: "POST", body: new URLSearchParams(fields) });
  });
  document.querySelectorAll("#filter-rows .filter").forEach(sync);
}

const form = $("#sql-form");
if (form) {
  const [run, explain, cancel, status, result] = ["#run", "#explain", "#cancel", "#sql-status", "#sql-result"].map($);
  let op = null;
  let aborter = null;
  const post = (url, fields, signal) =>
    fetch(url, { method: "POST", body: new URLSearchParams(fields), signal });

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (op) return;
    op = crypto.randomUUID();
    aborter = new AbortController();
    // 비활성화한 버튼의 값은 빠지므로 먼저 모은다.
    const fields = [...new FormData(form, event.submitter), ["op", op]];
    run.disabled = explain.disabled = true;
    cancel.disabled = false;
    status.textContent = "실행 중";
    result.replaceChildren();
    try {
      const response = await post("/sql/run", fields, aborter.signal);
      // 서버가 값을 이스케이프해 만든 조각이다.
      result.innerHTML = await response.text();
      status.textContent = "";
    } catch {
      status.textContent = aborter.signal.aborted
        ? "연결을 끊어 취소를 요청했습니다"
        : "pgdesk 서버에 연결하지 못했습니다";
    } finally {
      op = null;
      run.disabled = explain.disabled = false;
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
  $("#history")?.addEventListener("click", async (event) => {
    if (event.target.matches(".past")) {
      form.elements.sql.value = event.target.textContent;
      form.elements.sql.focus();
    } else if (event.target.matches("#clear-history")) {
      const cleared = await fetch("/sql/history/clear", { method: "POST" });
      if (cleared.ok) $("#history").remove();
    }
  });
}

const cell = $("#cell");
const pretty = (text) => {
  if (!/^\s*[[{]/.test(text)) return text;
  // 큰 정수가 바뀌면 원래 글자를 그대로 보여 준다.
  try {
    const value = JSON.parse(text);
    return /\d{16}/.test(text) ? text : JSON.stringify(value, null, 2);
  } catch {
    return text;
  }
};
// 가린 셀은 title 이 없다.
const full = (td) => td.dataset.value ?? td.getAttribute("title") ?? td.textContent;
// 이 행에서 외래 키로 이어진 곳. 값이 하나라도 NULL 이면 이어지지 않는다.
const linksOf = (td) => {
  const heads = [...td.closest("table").tHead.rows[0].cells];
  const value = (name) => td.parentElement.cells[heads.findIndex((th) => th.dataset.name === name)];
  return JSON.parse(heads[td.cellIndex].dataset.links ?? "[]")
    .filter((link) => link.pairs.every(([from]) => !value(from).classList.contains("null")))
    .map((link) => ({
      to: link.to,
      out: link.out,
      open: () => openView(link.path, link.pairs.flatMap(([from, to]) => [["c", to], ["o", "eq"], ["v", full(value(from))]])),
    }));
};
// 테이블 화면에서 키를 아는 행만 다른 연결과 견줄 수 있다.
const rowCompare = (td) => {
  const keys = [...td.closest("table").tHead.rows[0].cells].filter((th) => "key" in th.dataset);
  if (!filters || !keys.length) return [];
  const select = document.createElement("select");
  select.setAttribute("aria-label", "이 행을 비교할 연결");
  select.append(new Option("이 행을 다른 연결과 비교…", ""));
  const sources = [...$("#source").options];
  for (const { value, text, defaultSelected } of sources) if (!defaultSelected) select.append(new Option(text, value));
  select.addEventListener("change", () => {
    if (!select.value) return;
    const key = keys.flatMap((th) => [["c", th.dataset.name], ["o", "eq"], ["v", full(td.parentElement.cells[th.cellIndex])]]);
    openView(filters.getAttribute("action").replace("/t/", "/row/"), [...key, ["f", sources.find((o) => o.defaultSelected).value], ["w", select.value]]);
  });
  return [select];
};
$("#clear-agents")?.addEventListener("click", async () => {
  if ((await fetch("/agents/clear", { method: "POST" })).ok) location.reload();
});
for (const time of document.querySelectorAll("time[data-at]")) {
  time.textContent = new Date(time.dataset.at * 1000).toLocaleString("ko");
}
const csv = (table) => {
  const quote = (text) => `"${text.replaceAll('"', '""')}"`;
  const shown = (cells) => [...cells].filter((c) => !c.hidden);
  const heads = shown(table.tHead.rows[0].cells).map((th) => quote(th.dataset.name));
  const rows = [...table.tBodies[0].rows].map((row) =>
    // NULL 은 빈칸, 빈 문자열은 "" 로 구분한다.
    shown(row.cells).map((td) => (td.classList.contains("null") ? "" : quote(full(td)))).join(","),
  );
  return [heads.join(","), ...rows].join("\r\n");
};
document.addEventListener("click", (event) => {
  const td = event.target.closest(".grid td");
  // 복합 키의 일부가 NULL 이면 가리키는 행이 없다. 그때는 셀을 연다.
  const target = td && event.target.closest(".go") && linksOf(td).find((link) => link.out);
  if (target) {
    target.open();
  } else if (td && getSelection().isCollapsed) {
    const heads = td.closest("table").tHead.rows[0].cells;
    // 비교 화면에서는 줄의 머리가 컬럼 이름이다.
    cell.querySelector("strong").textContent = heads[td.cellIndex].dataset.name ?? heads[td.cellIndex].textContent;
    cell.querySelector("pre").textContent = pretty(full(td));
    $("#cell-links").replaceChildren(
      ...linksOf(td).map((link) => {
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = `${link.to} 에서 찾기`;
        button.addEventListener("click", link.open);
        return button;
      }),
      ...rowCompare(td),
    );
    cell.showModal();
  } else if (event.target === cell || event.target.closest("#cell .close")) {
    cell.close();
  } else if (event.target.closest("#cell .copy")) {
    navigator.clipboard.writeText(cell.querySelector("pre").textContent);
  } else if (event.target.closest(".csv")) {
    const table = event.target.closest(".tools").nextElementSibling.querySelector("table");
    const link = document.createElement("a");
    // 엑셀이 한글을 읽도록 BOM 을 붙인다.
    link.href = URL.createObjectURL(new Blob(["\ufeff", csv(table)], { type: "text/csv" }));
    link.download = `pgdesk-${new Date().toISOString().slice(0, 19).replaceAll(":", "")}.csv`;
    link.click();
    URL.revokeObjectURL(link.href);
  }
});
