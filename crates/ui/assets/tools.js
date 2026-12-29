"use strict";
// 테이블 바로 열기, 결과에서 찾기, 저장한 쿼리.
{
  const $ = (selector) => document.querySelector(selector);
  // 한글을 조합하는 중의 Enter 는 글자를 확정하는 것이다.
  const composing = (event) => event.isComposing || event.keyCode === 229;

  const jump = $("#jump");
  const [want, list] = [jump.querySelector("input"), jump.querySelector("ul")];
  const SHOWN = 50;
  const targets = [{ label: "SQL 실행", name: "sql 실행", full: "sql 실행", href: "/sql" }];
  for (const link of document.querySelectorAll("nav a")) {
    const schema = link.closest("ul").previousElementSibling.textContent;
    const label = `${schema}.${link.textContent}`;
    targets.push({ label, name: link.textContent.toLowerCase(), full: label.toLowerCase(), href: link.href });
  }
  const show = () => {
    const text = want.value.trim().toLowerCase();
    const rank = (t) => (t.name.startsWith(text) ? 0 : t.name.includes(text) ? 1 : t.full.includes(text) ? 2 : 3);
    const found = targets
      .map((target) => ({ target, rank: rank(target) }))
      .filter((f) => f.rank < 3)
      .sort((a, b) => a.rank - b.rank)
      .slice(0, SHOWN);
    list.replaceChildren(
      ...found.map(({ target }, i) => {
        const [item, link] = [document.createElement("li"), document.createElement("a")];
        link.href = target.href;
        link.textContent = target.label;
        link.tabIndex = -1;
        link.classList.toggle("chosen", i === 0);
        item.append(link);
        return item;
      }),
    );
  };
  want.addEventListener("input", show);
  want.addEventListener("keydown", (event) => {
    if (composing(event)) return;
    const links = [...list.querySelectorAll("a")];
    const at = links.findIndex((a) => a.matches(".chosen"));
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && links.length) {
      event.preventDefault();
      const next = links[(at + step + links.length) % links.length];
      links[at].classList.remove("chosen");
      next.classList.add("chosen");
      next.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter") {
      event.preventDefault();
      links[at]?.click();
    }
  });
  jump.addEventListener("click", (event) => {
    if (event.target === jump) jump.close();
  });

  const find = $("#find");
  const [text, count] = [find.querySelector("input"), find.querySelector("output")];
  let hits = [];
  let at = 0;
  const mark = (index) => {
    hits[at]?.classList.remove("found");
    at = index;
    hits[at]?.classList.add("found");
    hits[at]?.scrollIntoView({ block: "center", inline: "nearest" });
    count.textContent = text.value ? `${hits.length ? at + 1 : 0}/${hits.length}` : "";
  };
  const search = () => {
    hits[at]?.classList.remove("found");
    const wanted = text.value.toLowerCase();
    // 가린 셀은 보이는 글자만 찾는다. 감춘 컬럼은 건너뛴다.
    hits = wanted
      ? [...document.querySelectorAll(".grid td")].filter(
          (td) => !td.hidden && td.textContent.toLowerCase().includes(wanted),
        )
      : [];
    mark(0);
  };
  const closeFind = () => {
    hits[at]?.classList.remove("found");
    hits = [];
    find.hidden = true;
  };
  text.addEventListener("input", search);
  find.addEventListener("keydown", (event) => {
    if (composing(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      closeFind();
    } else if (event.key === "Enter" && event.target === text) {
      event.preventDefault();
      // 그사이 SQL 을 다시 실행했거나 컬럼을 숨겼을 수 있다.
      if (!hits[at] || hits.some((td) => !td.isConnected || td.hidden)) search();
      else mark((at + (event.shiftKey ? -1 : 1) + hits.length) % hits.length);
    }
  });
  find.querySelector("button").addEventListener("click", closeFind);

  document.addEventListener("keydown", (event) => {
    // 맥 입력칸의 Ctrl+K, Ctrl+F 는 편집 키다.
    const pressed = navigator.platform.startsWith("Mac") ? event.metaKey : event.ctrlKey;
    if (!pressed || event.shiftKey || event.altKey) return;
    // 한글 자판에서도 되도록 글자가 아니라 자리로 본다.
    if (event.code === "KeyK") {
      event.preventDefault();
      if (jump.open) return jump.close();
      if ($("dialog[open]")) return;
      want.value = "";
      show();
      jump.showModal();
    } else if (event.code === "KeyF" && $(".grid") && !$("dialog[open]")) {
      event.preventDefault();
      find.hidden = false;
      text.select();
      text.focus();
      search();
    }
  });

  const form = $("#sql-form");
  if (form) {
    const [name, status] = [$("#save-name"), $("#sql-status")];
    const send = async (url, fields) => {
      const body = new URLSearchParams({ source: form.elements.source.value, ...fields });
      const response = await fetch(url, { method: "POST", body }).catch(() => null);
      const reply = response ? await response.text() : "pgdesk 서버에 연결하지 못했습니다";
      if (response?.ok) $("#saved").innerHTML = reply; // 서버가 이스케이프해 만든 조각이다.
      status.textContent = response?.ok ? "" : reply;
      return response?.ok;
    };
    const save = async () => {
      if (await send("/sql/saved", { name: name.value, sql: form.elements.sql.value })) {
        status.textContent = "저장했습니다";
      }
    };
    $("#save").addEventListener("click", save);
    // 이름 칸의 Enter 가 SQL 을 실행하지 않게 한다.
    name.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" || event.metaKey || event.ctrlKey || composing(event)) return;
      event.preventDefault();
      save();
    });
    $("#saved").addEventListener("click", (event) => {
      const item = event.target.closest("li");
      if (event.target.closest(".load")) {
        name.value = item.dataset.name;
        form.elements.sql.value = item.querySelector("code").textContent;
        form.elements.sql.focus();
      } else if (event.target.closest(".delete")) {
        send("/sql/saved/delete", { name: item.dataset.name });
      }
    });
  }
}
