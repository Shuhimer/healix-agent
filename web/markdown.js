// A bounded Markdown subset for chat. Never interpret supplied tags, attributes
// or images. When a budget is exhausted the original text remains readable.
const token = /(`[^`\n]+`|!?\[[^\]\n]{1,512}\]\([^()\s]{1,2048}\)|\*\*[^*\n]+\*\*|~~[^~\n]+~~|\b__[^_\n]+__\b|\*[^*\n]+\*|\b_[^_\n]+_\b|\\[\\`*_[\]~]|(?<![^\s(])https:\/\/[^\s<>"'`]{1,2048}(?![^\s<>"'`]))/gi;
const fence = /^ {0,3}(`{3,}|~{3,})\s*([^\s`~]*)/;
const bullet = /^( *)([-+*]|\d{1,9}[.)])\s+(.+)/;
const cells = line => line.trim().replace(/^\||\|$/g, "").split(/(?<!\\)\|/).map(s => s.trim().replaceAll("\\|","|"));

function destination(raw) {
  if (!/^https?:\/\//i.test(raw) || /[\\\x00-\x20\x7f]/.test(raw)) return;
  try {
    const url = new URL(raw);
    if (!url.username && !url.password) return url;
  } catch { /* Leave malformed destinations visible as typed. */ }
}

export function markdown(root, source, decorate) {
  const text = String(source ?? "");
  root.classList.add("markdown");
  // A single ordinary line has no block or inline syntax to tokenize.
  if (text.length > 131072 || (text.trim() && !/[\n\r#>`~*_\[\\]/.test(text)
      && !/https:\/\//i.test(text) && !/^ *(?:[-+]|\d{1,9}[.)])(?:\s|--)/.test(text))) {
    root.textContent = text;
    return;
  }
  let remaining = 3000;
  const limit = Symbol();
  function add(parent, tag, content) {
    if (--remaining < 0) throw limit;
    const child = document.createElement(tag);
    if (content !== undefined) child.textContent = content;
    parent.append(child);
    return child;
  }
  function link(parent, label, url) {
    const a = add(parent, "a", label || url.href);
    a.href = url.href;
    a.target = "_blank";
    a.rel = "noopener noreferrer nofollow";
    a.title = url.href;
    return a;
  }
  function bare(parent, s) {
    let raw = s.replace(/[.,?!;:…。，？！]+$/, "");
    if (raw.endsWith(")") && raw.split(")").length > raw.split("(").length) raw = raw.slice(0,-1);
    const url = destination(raw);
    if (!url) return parent.append(s);
    if (raw.length === s.length) return link(parent, raw, url);
    const wrap = add(parent, "span");
    wrap.className = "md-url";
    const a = link(wrap, raw, url);
    // Leave a few characters with the punctuation in normal line breaking.
    const chars = Array.from(raw);
    a.replaceChildren();
    add(a, "span", chars.slice(0,-4).join(""));
    a.append(chars.slice(-4).join(""));
    wrap.append(s.slice(raw.length));
  }
  function highlight(node, language, body) {
    if (body.length > 8192 || !/^(?:js|jsx|javascript|ts|tsx|typescript|rust|rs|json)$/i.test(language)) {
      node.textContent = body;
      return;
    }
    // Only style common single-line tokens. Keep code as literal text for copying.
    const lex = /\/\/[^\n]*|"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|\b(?:const|let|var|fn|pub|mut|async|await|function|return|if|else|for|while|true|false|null|import|export|use|struct|enum|match)\b/g;
    let start = 0;
    for (const {0: word, index} of body.matchAll(lex)) {
      node.append(body.slice(start, index));
      add(node, "span", word).className = word.startsWith("/") ? "md-comment"
        : /^["']/.test(word) ? "md-string" : "md-keyword";
      start = index + word.length;
    }
    node.append(body.slice(start));
  }
  function inline(parent, value, depth = 0) {
    if (depth > 2 || value.length > 8192) return parent.append(value);
    let start = 0;
    for (const match of value.matchAll(token)) {
      const s = match[0];
      parent.append(value.slice(start, match.index));
      start = match.index + s.length;
      if (s[0] === "\\") parent.append(s.slice(1));
      else if (s[0] === "`") add(parent, "code", s.slice(1,-1));
      else if (s[0] === "!") parent.append(s);
      else if (/^https:/i.test(s)) bare(parent, s);
      else if (s[0] === "[") {
        const cut = s.indexOf("](");
        const url = destination(s.slice(cut+2,-1));
        if (!url) { parent.append(s); continue; }
        link(parent, s.slice(1,cut), url);
        add(parent, "small", " (" + url.host + ")");
      } else {
        const n = s[0] === s[1] ? 2 : 1;
        inline(add(parent, s[0] === "~" ? "del" : n === 2 ? "strong" : "em"), s.slice(n,-n), depth+1);
      }
    }
    parent.append(value.slice(start));
  }

  const lines = text.replace(/\r\n?/g,"\n").split("\n");
  const lists = [];
  let paragraph, quote;
  try {
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const code = line.match(fence);
      const heading = line.match(/^ {0,3}(#{1,6})\s+(.+)/);
      const item = line.match(bullet);
      const quoted = line.match(/^ {0,3}> ?(.*)/);
      const divider = /^(?:-{3,}|\*{3,}|_{3,})$/.test(line.trim());
      const separators = line.includes("|") && lines[i+1]?.includes("|") ? cells(lines[i+1]) : [];
      const table = separators.length > 0 && separators.length <= 64 &&
        separators.every(s => /^:?-+:?$/.test(s)) && cells(line).length === separators.length;
      if (!item || divider) lists.length = 0;
      if (!quoted) quote = null;
      if (!line.trim() || code || heading || table || item || quoted || divider) paragraph = null;
      if (!line.trim()) continue;
      if (code) {
        const from = ++i;
        const marker = code[1];
        while (i < lines.length) {
          const close = lines[i].trim();
          if (close.startsWith(marker) && !close.split("").some(c => c !== marker[0])) break;
          i++;
        }
        const pre = add(root,"pre");
        if (code[2]) add(pre,"small",code[2]);
        highlight(add(pre,"code"), code[2], lines.slice(from,i).join("\n"));
        decorate?.(pre, i - from);
      } else if (heading) inline(add(root,"h"+heading[1].length),heading[2]);
      else if (divider) add(root,"hr");
      else if (quoted) {
        if (quote) add(quote,"br");
        else quote = add(root,"blockquote");
        inline(quote,quoted[1]);
      } else if (table) {
        const wrap = add(root,"div");
        wrap.className = "md-table";
        wrap.tabIndex = 0;
        const grid = add(wrap,"table");
        const row = (section, data, tag) => {
          const tr = add(section,"tr");
          data.forEach((value,j) => {
            const cell = add(tr,tag);
            const sep = separators[j] || "";
            if (sep.endsWith(":")) cell.className = sep.startsWith(":") ? "md-center" : "md-right";
            inline(cell,value);
          });
        };
        row(add(grid,"thead"),cells(line),"th");
        const body = add(grid,"tbody");
        i++;
        while (lines[i+1]?.includes("|") && !fence.test(lines[i+1])) row(body,cells(lines[++i]),"td");
      } else if (item) {
        const indent = Math.min(16,item[1].length);
        const tag = item[2].length > 1 ? "ol" : "ul";
        while (lists.length && lists.at(-1).indent > indent) lists.pop();
        if (lists.at(-1)?.indent === indent && lists.at(-1).tag !== tag) lists.pop();
        if (lists.at(-1)?.indent !== indent) {
          const list = add(lists.at(-1)?.last || root,tag);
          if (tag === "ol") list.start = parseInt(item[2],10);
          lists.push({indent,tag,list});
        }
        const level = lists.at(-1);
        level.last = add(level.list,"li");
        inline(level.last,item[3].replace(/^\[([ xX])\] /, (_,x) => x === " " ? "☐ " : "☑ "));
      } else {
        if (paragraph) add(paragraph,"br");
        else paragraph = add(root,"p");
        inline(paragraph,line);
      }
    }
  } catch (error) {
    if (error !== limit) throw error;
    root.textContent = text;
  }
}
