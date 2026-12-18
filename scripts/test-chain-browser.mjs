import assert from 'node:assert/strict';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';

if (!process.env.PLAYWRIGHT_MODULE || process.env.CI !== 'true') throw Error('Use run-chain-mock.ps1');
const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href);
const browser = await chromium.launch();
try {
  const page = await browser.newPage({ viewport: {width: 960, height: 720} });
  page.setDefaultTimeout(10000);
  page.on('pageerror', e => console.error(e));
  await page.route('**/*', r => new URL(r.request().url()).origin === 'http://127.0.0.1:1440' ? r.continue() : r.abort());
  await page.addInitScript(() => {
    const nodes = ['first','backup','exit'].map(id => ({id, name:id === 'backup' ? 'backup | AnyTLS' : id, subscription_id:'s', subscription_name:'Example', server:'edge.node', protocol:'vless', port:443, tls:{enabled:false}, transport:{type:'tcp'}}));
    const settings = {ui_mode:'pro',locale:'zh',core_type:'singbox',theme:'day',extra_inbounds:[],hero_style:'classic',current_node_id:'first'};
    const chain = {id:'c',name:'Example chain',enabled:false,hops:[{kind:'pool',pool_id:'p'},{kind:'node',node_id:'exit'}]};
    const pool = {id:'p',member_key:'all-s-members',name:'flow-' + 'very-long-name-'.repeat(10),selection:{automatic:true,monitor:true},mode:{mode:'subscription',subscription_id:'s'}};
    window.fixedChain = () => { chain.hops[0] = {kind:'node',node_id:'first'}; status = null; };
    let status = null;
    window.calls = [];
    window.__exitIp = {ip:'203.0.113.6',countryCode:'HK',viaProxy:true,source:'mock'};
    window.__setMembers = members => { status = {...status, members}; };
    window.__stall = stall => { status = {...status, stall}; };
    window.failover = e => ((window.handlers ??= {})['chain-failover'] ??=[]).forEach(f => f(e));
    window.coreStatus = e => ((window.handlers ??= {})['core-status-changed'] ??=[]).forEach(f => f(e));
    window.__select = id => { settings.current_node_id = id; };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener(){}};
    const callbacks = [];
    window.__TAURI_INTERNALS__ = {
      metadata:{currentWindow:{label:'main'},currentWebview:{label:'main'}}, transformCallback:fn=>callbacks.push(fn)-1, unregisterCallback(){},
      async invoke(cmd,args) {
        window.calls.push([cmd,args]);
        // Every listener of an event gets it (the app shell's and the page's).
        if (cmd === 'plugin:event|listen') ((window.handlers ??= {})[args.event] ??= []).push(callbacks[args.handler]);
        if (cmd === 'use_chain') {
          await new Promise(resolve => {window.finishSwitch=resolve;});
          chain.enabled = true;
          settings.current_node_id = 'chain:c';
          status = {chain_id:'c',members:[],ms:null,reason:'initial',busy:true,excluded:{cooldown:1}};
          window.publishMember = () => { status = {...status,members:[['p','backup']],ms:157,reason:'failed',busy:false}; };
          return [false,[],[]];
        }
        if (cmd === 'check_exit_ip' && window.holdIp) {
          window.holdIp = false;
          const answer = structuredClone(window.__exitIp);
          await new Promise(resolve => { window.releaseIp = resolve; });
          return answer;
        }
        if (cmd === 'check_exit_ip' && window.missOnce) {
          window.missOnce = false;
          return null;
        }
        if (cmd === 'optimize_chain') {
          if (args.id !== 'c' || settings.current_node_id !== 'chain:c') throw Error('inactive');
          status = {...status,reason:'manual',ms:87};
          return;
        }
        return structuredClone(({
          get_settings:settings, get_proxy_status:{...settings,config_apply_failed:!!window.failed,running:true,core_type:'singbox',runtime_source:'generated',core_started_at:window.started ?? null,mixed_port:2080,api_port:19090,up_speed:0,down_speed:0,upload_total:0,download_total:0},
          list_chains:[chain],list_pools:[pool],list_chain_usage:{},node_chain_refs:{first:['c'],backup:['c'],exit:['c']},chain_selection_status:status,
          list_all_nodes:nodes,list_deleted_nodes:[],list_subscription_nodes:[...nodes,{...nodes[0],id:'filtered',protocol:'unknown'}],list_subscriptions:[{id:'s',name:'Example',enabled:true,source_kind:'url'}],
          get_core_info:{},get_lan_ip:'127.0.0.1', check_exit_ip:window.__exitIp ?? null, check_ip_metadata:{ip:'203.0.113.7'}, measure_chain_latency:157, diagnose_chain:{hops:[{kind:'pool',label:'flow',stale:false,soloMs:40,chainedMs:null},{kind:'node',label:'exit',stale:false,soloMs:90,chainedMs:210}],exit:{geo:{ip:'198.51.100.9',countryCode:'US'}}}, 'plugin:event|listen':1,'plugin:app|version':'1.0.48',
        })[cmd] ?? null);
      },
    };
  });
  await page.goto('http://127.0.0.1:1440/');
  const nav = page.locator('.topnav-item');
  await nav.filter({hasText:/^代理链$/}).click();
  const card = page.locator('.chain-card');
  const pool = page.locator('.chain-pool-row');
  const height0 = (await card.boundingBox()).height;
  const probes = () => page.evaluate(() => calls.filter(([c]) => c === 'check_exit_ip').length);
  const line = text => page.waitForFunction(text => document.querySelector('.chain-card-members')?.textContent.trim() === text, text);
  const liveLine = ip => line(`落地IP: ${ip} HK 157 ms · 当前出口`);
  await card.getByText('使用此链').click();
  await card.getByText('切换中…').waitFor();
  assert.ok(await card.getByRole('button',{name:'切换中…'}).isDisabled());
  await page.evaluate(()=>window.finishSwitch());
  await card.getByText('使用中').waitFor();
  await card.getByText('使用此链').waitFor();
  const members = card.locator('.chain-card-members');
  await members.getByText('整链测速中…').waitFor();
  const beforeReady = await probes();
  await page.evaluate(()=>window.publishMember());
  await pool.getByText(/backup · 157 ms/).waitFor();
  await liveLine('203.0.113.6');
  assert.equal(await probes(), beforeReady+1, 'measure once when the initial member arrives');
  // Pool row: hop role · member · whole-chain latency; no subscription name, reason/exclusions hover-only.
  const rowText = pool.locator('.chain-pool-row-kw');
  assert.equal((await rowText.innerText()).trim(), '第 1 跳前置 · backup · 157 ms');
  assert.doesNotMatch(await pool.innerText(), /Example|首次选择|已排除|故障转移/);
  const tip = await rowText.getAttribute('data-fast-tip') ?? await rowText.getAttribute('title');
  assert.match(tip ?? '', /故障转移/);
  assert.match(tip ?? '', /已排除 cooldown 1/);
  assert.equal(await card.locator('.chain-card-name').innerText(),'Example chain');
  // A change with no event must trigger an independent reading while staying on this page.
  await page.evaluate(() => { window.__setMembers([['p','first']]); window.__exitIp.ip = '203.0.113.8'; window.missOnce = true; });
  await liveLine('203.0.113.8');
  assert.equal(await probes(), beforeReady+3, 'one bounded retry after the first IP lookup missed');
  // The next path changes while the first request is still in flight.
  await page.evaluate(() => {
    window.__exitIp.ip = '203.0.113.9'; window.holdIp = true;
    window.__setMembers([['p','backup']]); window.failover({payload:true});
  });
  await page.waitForFunction(() => !!window.releaseIp);
  await page.getByText(/已自动切换到验证通过的成员/).first().waitFor();
  assert.doesNotMatch(await members.textContent(),/203\.0\.113\.8/);
  await page.evaluate(() => {
    window.__exitIp.ip = '203.0.113.7'; window.__setMembers([['p','first']]); window.releaseIp();
  });
  await liveLine('203.0.113.7');
  const stable = await probes();
  await page.waitForTimeout(3200);
  assert.equal(await probes(), stable, 'unchanged member heartbeat must not remeasure');
  console.log('PASS chain-only initial member, silent switch, retry, mid-probe switch and stable polling');
  const style = await members.evaluate(el => {
    const css = (sel) => getComputedStyle(el.querySelector(sel));
    const probe = document.createElement('span'); probe.className = 'lat-good'; document.body.append(probe);
    const good = getComputedStyle(probe).color; probe.remove();
    const r = el.getBoundingClientRect();
    return {
      height: r.height, inside: r.right <= 960, oneLine: el.scrollWidth <= el.clientWidth && Math.round(r.height) <= 20,
      ipMono: (css('.chain-exit-main').fontFamily.includes('monospace') && css('.chain-exit-main').fontVariantNumeric.includes('tabular-nums')), ipWeight: Number(css('.chain-exit-main').fontWeight),
      ipBright: css('.chain-exit-main').color,
      label: css('.chain-exit-label').color === getComputedStyle(el).color && parseFloat(css('.chain-exit-label').fontSize) < parseFloat(css('.chain-exit').fontSize),
      regionPill: css('.chain-exit-region').borderRadius === '999px' && css('.chain-exit-region').color === 'rgb(46, 134, 200)' && /0\.15\)/.test(css('.chain-exit-region').backgroundColor) && parseFloat(css('.chain-exit-region').fontSize) < parseFloat(css('.chain-exit').fontSize),
      msColor: css('.chain-exit-ms').color, good,
      stateSmall: parseFloat(css('.chain-exit-state').fontSize) < parseFloat(css('.chain-exit').fontSize) && Number(css('.chain-exit-state').opacity) < 1,
      muted: getComputedStyle(el).color,
    };
  });
  assert.ok(style.inside && style.oneLine, JSON.stringify(style));
  assert.ok(style.ipMono && style.ipWeight >= 600 && style.ipBright !== style.muted, JSON.stringify(style));
  assert.ok(style.label && style.regionPill && style.msColor === style.good && style.stateSmall, JSON.stringify(style));
  assert.equal((await card.boundingBox()).height, height0, 'the styled line keeps the card height');
  await page.locator('.topnav-theme-btn').last().click();
  await page.waitForFunction(() => getComputedStyle(document.querySelector('.chain-exit-region')).color === 'rgb(107, 182, 232)');
  assert.equal((await card.boundingBox()).height,height0);
  await page.locator('.topnav-theme-btn').first().click();
  const repeated = await page.evaluate(async () => {
    const {chainSampleKeys} = await import('/src/chainLive.ts');
    const chain = {id:'twice', hops:[{kind:'pool',pool_id:'p'},{kind:'pool',pool_id:'p'},{kind:'node',node_id:'exit'}]};
    const pool = {id:'p',member_key:'set',selection:{automatic:true}};
    const keys = ids => chainSampleKeys(chain,ids.map(id=>['p',id]),[],[pool]);
    return [keys(['a']), keys(['a','b']), keys(['a','c'])];
  });
  assert.ok(!repeated[0].ready && repeated[1].ready && repeated[2].ready);
  assert.notEqual(repeated[1].pathKey,repeated[2].pathKey);
  console.log('PASS sky-blue pill in both themes and repeated pool hops');
  // Dashboard sees fewer nodes than the editor. Hold the page's own new probe
  // to prove the dashboard reading is reusable before that probe completes.
  await page.evaluate(() => { window.__exitIp.ip = '203.0.113.10'; });
  await nav.filter({hasText:/^概览$/}).click();
  await page.locator('.exit-summary').getByText('203.0.113.10').waitFor();
  await page.evaluate(() => { window.__exitIp.ip = '203.0.113.7'; window.holdIp = true; delete window.releaseIp; });
  await nav.filter({hasText:/^代理链$/}).click();
  await page.waitForFunction(() => !!window.releaseIp);
  await liveLine('203.0.113.10');
  await page.evaluate(()=>window.releaseIp());
  await liveLine('203.0.113.7');
  console.log('PASS shared pool keys with filtered nodes and independent page entry probe');
  const colors = await page.locator('.chain-pool-row .pill,.chain-active,.chain-card-badges .glass-btn').evaluateAll(els => els.map(el => {
    const css = getComputedStyle(el);
    return [css.backgroundColor, css.color, css.borderRadius, css.opacity];
  }));
  assert.equal(colors.length,5);
  assert.equal(new Set(colors.slice(1).map(c=>c[1])).size,4);
  assert.ok(colors.every(([bg]) => /0\.15\)/.test(bg)),JSON.stringify(colors));
  assert.equal(colors[0][2],'999px');
  assert.ok(await pool.locator('.chain-ref').evaluate(el => getComputedStyle(el).backgroundColor === 'rgba(0, 0, 0, 0)' && getComputedStyle(el).borderWidth === '0px'));
  await card.locator('.rule-menu-trigger').click();
  await card.getByText('重新选优').click();
  await pool.getByText(/87 ms/).waitFor();
  assert.equal(await page.evaluate(() => calls.filter(([c]) => c === 'optimize_chain').length), 1);
  assert.equal(await pool.locator('.chain-ref').innerText(), '引用1');
  console.log('Pool geometry', await pool.evaluate(row => [...row.children].map(el => [el.className,el.clientWidth,el.offsetTop])));
  assert.ok(await pool.evaluate(row => {
    const name = row.querySelector('.chain-pool-name');
    const desc = row.querySelector('.chain-pool-row-kw');
    return name.dataset.fastTip === name.innerText.trim() && name.clientWidth > row.clientWidth / 2 && name.scrollWidth > name.clientWidth &&
      desc.getBoundingClientRect().top >= name.getBoundingClientRect().bottom && row.scrollWidth <= row.clientWidth && row.getBoundingClientRect().right <= 960;
  }));
  console.log('PASS 960 long pool name, direct use, active optimize');
  // Stalled (no usable candidate): the line keeps the measured exit and says
  // why and when it retries, in place of the state word — no modal, same height.
  await page.evaluate(() => window.__stall({cause:'failed',cooling:2,total:2,retry_at:Math.floor(Date.now()/1000) + 719}));
  await page.waitForFunction(() => /候选 2 条全部检测失败 · 约 12 分钟后重试$/.test(document.querySelector('.chain-card-members')?.textContent ?? ''), null, {timeout: 8000});
  assert.match(await members.textContent(), /^落地IP: 203\.0\.113\.7 HK 157 ms · /);
  assert.equal((await card.boundingBox()).height, height0);
  assert.ok(await page.evaluate(() => !document.querySelector('.modal-backdrop')), 'a stall never opens a modal');
  assert.equal(await page.evaluate(() => getComputedStyle(document.querySelector('.chain-card-members .chain-exit-state')).color), await page.evaluate(() => { const p = document.createElement('span'); p.style.color = 'var(--danger)'; document.body.append(p); const c = getComputedStyle(p).color; p.remove(); return c; }));
  // The background report is a single toast, never a modal.
  await page.evaluate(() => window.failover({payload:false}));
  await page.getByText('整链检测未通过，候选已冷却；代理链页卡片显示原因和重试时间').waitFor();
  assert.ok(await page.evaluate(() => !document.querySelector('.modal-backdrop')));
  await page.evaluate(() => {
    window.__exitIp.ip = '2001:0db8:1111:2222:3333:4444:5555:6666';
    window.__stall({cause:'cooling',cooling:2,total:2,retry_at:Math.floor(Date.now()/1000)+719});
    window.failover({payload:true});
  });
  await page.waitForFunction(() => /2001:0db8:.*冷却/.test(document.querySelector('.chain-card-members')?.textContent ?? ''));
  assert.equal((await card.boundingBox()).height, height0);
  assert.ok(await members.evaluate(el => el.scrollWidth <= el.clientWidth &&
    el.querySelector('.chain-exit-state').getBoundingClientRect().right <= el.getBoundingClientRect().right + 1));
  await page.evaluate(() => { window.__exitIp.ip = '203.0.113.7'; window.__stall(null); window.failover({payload:true}); });
  await liveLine('203.0.113.7');
  // 「检测」: the diagnosis's real exit and whole-chain latency fill the line.
  await card.locator('.chain-test').click();
  await page.locator('.chain-diag-modal').getByRole('button',{name:'开始诊断'}).click();
  await line('落地IP: 198.51.100.9 US 210 ms · 当前出口');
  assert.equal(await page.evaluate(() => getComputedStyle(document.querySelector('.chain-card-members .chain-exit-ms')).color), await page.evaluate(() => { const p = document.createElement('span'); p.className = 'lat-ok'; document.body.append(p); const c = getComputedStyle(p).color; p.remove(); return c; }), '210 ms takes the node latency "ok" color');
  await page.locator('.chain-diag-modal .icon-btn').click();
  // Away from the chain: the same reading, marked as the last one.
  await page.evaluate(() => { window.__select('first'); window.coreStatus({event:'core-status-changed', payload:{running:true}}); });
  await card.getByText('已启用').waitFor();
  await line('落地IP: 198.51.100.9 US 210 ms · 上次实测');
  assert.equal((await card.boundingBox()).height, height0);
  // Another core session: manual pools pick their member again on regeneration,
  // so a reading of the previous core is void.
  await page.evaluate(() => { window.started = 1; window.coreStatus({event:'core-status-changed', payload:{running:true}}); });
  await page.waitForFunction(() => document.querySelector('.chain-card-members')?.textContent === '未测', null, {timeout: 8000});
  assert.equal((await card.boundingBox()).height, height0);
  const beforeFailure = await probes();
  await page.evaluate(async () => {
    window.__select('chain:c');
    window.failed = true;
    await (await import('/src/api.ts')).getProxyStatus();
    window.failover({payload:true});
  });
  await card.getByText('已启用').waitFor();
  assert.equal(await probes(),beforeFailure);
  await page.evaluate(async () => {
    window.failed = false;
    await (await import('/src/api.ts')).getProxyStatus();
  });
  await members.getByText('203.0.113.7').waitFor();
  assert.equal(await probes(),beforeFailure+1);
  console.log('PASS exit line: entry/diag fill, styled segments, stall tail, last measured, untested, apply recovery');
  await nav.filter({hasText:/^节点$/}).click();
  const row = page.locator('[data-node-id="backup"]');
  await row.locator('.chain-ref').getByText('引用1').or(row.locator('.chain-ref').filter({hasText:'引用1'})).first().waitFor();
  await row.click({button:'right'});
  await page.locator('[role="menuitem"].danger').click();
  const confirm = page.getByRole('alertdialog');
  assert.match(await confirm.innerText(),/1 条代理链/);
  await confirm.getByRole('button',{name:'删除',exact:true}).click();
  await page.waitForFunction(()=>window.calls.some(([cmd])=>cmd==='delete_node'));
  const deletion = await page.evaluate(()=>window.calls.find(([cmd])=>cmd==='delete_node')[1]);
  assert.equal(deletion.id,'backup');
  assert.deepEqual(deletion.confirmedChains,['c']);
  console.log('PASS reference and confirmation');
  await page.evaluate(() => { window.fixedChain(); window.__exitIp.ip = '203.0.113.11'; });
  await nav.filter({hasText:/^代理链$/}).click();
  await liveLine('203.0.113.11');
  assert.equal((await card.boundingBox()).height, height0);
  console.log('PASS fixed chain on entry, card height',height0);
} finally { await browser.close(); }

// Only the chain mock module. Never launch the desktop binary or a proxy core.
execFileSync('cargo',['test','--offline','--release','--lib','chain_selection::tests::'],{
  cwd:fileURLToPath(new URL('../src-tauri/',import.meta.url)),stdio:'inherit',
});
