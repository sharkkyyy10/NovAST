// ==UserScript==
// @name         NovAST Bridge
// @namespace    https://github.com/sharkkyyy10/NovAST
// @version      2.2.0
// @description  Insert ranked code context from your editor cursor into a chat box
// @match        https://chatgpt.com/*
// @match        https://gemini.google.com/*
// @match        https://claude.ai/*
// @grant        GM_xmlhttpRequest
// @grant        GM_getValue
// @grant        GM_setValue
// @connect      127.0.0.1
// ==/UserScript==

(function () {
  'use strict';
  const PORT = 6543;
  const BUDGET = 4000;

  function token() {
    let t = GM_getValue('novastToken', '');
    if (!t) {
      t = (window.prompt('NovAST bridge token (run `novast token`):') || '').trim();
      if (t) GM_setValue('novastToken', t);
    }
    return t;
  }

  function findInput() {
    return document.querySelector('#prompt-textarea, div[contenteditable="true"][role="textbox"], div.ProseMirror[contenteditable="true"], rich-textarea div[contenteditable="true"], textarea');
  }

  function insert(input, text) {
    input.focus();
    if (input instanceof HTMLTextAreaElement) {
      const at = input.selectionStart ?? 0;
      input.setRangeText(text, at, input.selectionEnd ?? at, 'end');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      return;
    }
    // Rich editors (ProseMirror, Quill) keep their own model: insert like a user would.
    if (!document.execCommand('insertText', false, text)) {
      const dt = new DataTransfer();
      dt.setData('text/plain', text);
      input.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true }));
    }
  }

  function flash(btn, label) {
    btn.textContent = label;
    setTimeout(() => (btn.textContent = 'NovAST'), 2500);
  }

  function fetchContext(btn) {
    const t = token();
    if (!t) return flash(btn, 'no token');
    GM_xmlhttpRequest({
      method: 'GET',
      url: `http://127.0.0.1:${PORT}/context?budget=${BUDGET}`,
      headers: { 'X-NovAST-Token': t },
      onload(res) {
        let data = {};
        try { data = JSON.parse(res.responseText); } catch (_) { /* ignore */ }
        if (res.status === 401) { GM_setValue('novastToken', ''); return flash(btn, 'bad token'); }
        if (res.status !== 200) { console.warn('NovAST:', data.error || res.status); return flash(btn, 'no context'); }
        const input = findInput();
        if (!input) return flash(btn, 'no input');
        insert(input, `${data.context}\n\n`);
        flash(btn, `${data.tokens} tokens`);
      },
      onerror() { flash(btn, 'bridge off'); },
    });
  }

  function mount() {
    if (document.getElementById('novast-btn')) return;
    const btn = document.createElement('button');
    btn.id = 'novast-btn';
    btn.type = 'button';
    btn.textContent = 'NovAST';
    btn.title = 'Insert context from your editor cursor (needs `novast serve`)';
    btn.style.cssText = 'position:fixed;right:16px;bottom:96px;z-index:2147483647;padding:6px 12px;border:0;border-radius:8px;background:#0f766e;color:#fff;font:600 12px system-ui;cursor:pointer;box-shadow:0 2px 8px rgba(0,0,0,.25)';
    btn.addEventListener('click', (e) => { e.preventDefault(); fetchContext(btn); });
    document.body.appendChild(btn);
  }

  mount();
  setInterval(mount, 2000); // chat apps re-render the page
})();
