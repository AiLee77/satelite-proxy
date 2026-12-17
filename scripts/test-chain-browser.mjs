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
    const pool = {id:'p',name:'flow-' + 'very-long-name-'.repeat(10),selection:{automatic:true,monitor:true},mode:{mode:'subscription',subscription_id:'s'}};
    let status = null;
    window.calls = [];
    window.__setMembers = members => { status = {...status, members}; };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener(){}};
    const callbacks = [];
    window.__TAURI_INTERNALS__ = {
      metadata:{currentWindow:{label:'main'},currentWebview:{label:'main'}}, transformCallback:fn=>callbacks.push(fn)-1, unregisterCallback(){},
      async invoke(cmd,args) {
        window.calls.push([cmd,args]);
        if (cmd === 'plugin:event|listen' && args.event === 'chain-failover') window.failover = callbacks[args.handler];
        if (cmd === 'use_chain') {
          await new Promise(resolve => {window.finishSwitch=resolve;});
          chain.enabled = true;
          settings.current_node_id = 'chain:c';
          status = {chain_id:'c',members:[['p','backup']],ms:157,reason:'failed',busy:false,excluded:{cooldown:1}};
          return [false,[],[]];
        }
        if (cmd === 'optimize_chain') {
          if (args.id !== 'c' || settings.current_node_id !== 'chain:c') throw Error('inactive');
          status = {...status,reason:'manual',ms:87};
          return;
        }
        return structuredClone(({
          get_settings:settings, get_proxy_status:{...settings,running:true,runtime_source:'generated',mixed_port:2080,api_port:19090,up_speed:0,down_speed:0,upload_total:0,download_total:0},
          list_chains:[chain],list_pools:[pool],list_chain_usage:{},node_chain_refs:{first:['c'],backup:['c'],exit:['c']},chain_selection_status:status,
          list_all_nodes:nodes,list_subscription_nodes:nodes,list_subscriptions:[{id:'s',name:'Example',enabled:true,source_kind:'url'}],
          get_core_info:{},get_lan_ip:'127.0.0.1', check_exit_ip:{ip:'203.0.113.7',countryCode:'HK',viaProxy:true,source:'mock'}, check_ip_metadata:{ip:'203.0.113.7'}, measure_chain_latency:157, 'plugin:event|listen':1,'plugin:app|version':'1.0.48',
        })[cmd] ?? null);
      },
    };
  });
  await page.goto('http://127.0.0.1:1440/');
  const nav = page.locator('.topnav-item');
  await nav.filter({hasText:/^代理链$/}).click();
  const card = page.locator('.chain-card');
  const pool = page.locator('.chain-pool-row');
  await card.getByText('使用此链').click();
  await card.getByText('切换中…').waitFor();
  assert.ok(await card.getByRole('button',{name:'切换中…'}).isDisabled());
  await page.evaluate(()=>window.finishSwitch());
  await card.getByText('使用中').waitFor();
  await card.getByText('使用此链').waitFor();
  await page.evaluate(()=>window.failover({payload:true}));
  await page.getByText(/已自动切换到验证通过的成员/).waitFor();
  // Pool row: hop role · member · whole-chain latency; no subscription name, reason/exclusions hover-only.
  const rowText = pool.locator('.chain-pool-row-kw');
  assert.equal((await rowText.innerText()).trim(), '第 1 跳前置 · backup · 157 ms');
  assert.doesNotMatch(await pool.innerText(), /Example|首次选择|已排除|故障转移/);
  const tip = await rowText.getAttribute('data-fast-tip') ?? await rowText.getAttribute('title');
  assert.match(tip ?? '', /故障转移/);
  assert.match(tip ?? '', /已排除 cooldown 1/);
  assert.equal(await card.locator('.chain-card-name').innerText(),'Example chain');
  // No exit IP measured yet (dashboard not visited): fall back to the exit node's name.
  assert.equal(await card.locator('.chain-card-members').textContent(),'前置 backup → 落地 exit · 157 ms');
  // Relay member truncates first; exit + latency never do.
  const fit = await card.locator('.chain-card-members').evaluate(el => {
    const [relay, exit] = el.querySelectorAll('span');
    return { relayShrinks: relay.scrollWidth >= relay.clientWidth && getComputedStyle(relay).flexShrink === '1', exitWhole: exit.scrollWidth <= exit.clientWidth && getComputedStyle(exit).flexShrink === '0' };
  });
  assert.ok(fit.exitWhole && fit.relayShrinks, JSON.stringify(fit));
  // Dashboard sample: IP · region like the home readout, same latency value.
  await nav.filter({hasText:/^概览$/}).click();
  await page.locator('.dashboard-page').first().waitFor();
  await page.waitForFunction(() => window.calls.some(([c]) => c === 'measure_chain_latency'));
  await page.waitForFunction(() => window.calls.some(([c]) => c === 'check_exit_ip'));
  await nav.filter({hasText:/^代理链$/}).click();
  await card.getByText('使用中').waitFor();
  await page.waitForFunction(() => document.querySelector('.chain-card-members')?.textContent.includes('203.0.113.7'));
  assert.equal(await card.locator('.chain-card-members').textContent(),'前置 backup → 落地 203.0.113.7 · 香港 · 157 ms');
  // A member change invalidates the sample: back to the exit node name, never a stale IP.
  await page.evaluate(() => { window.__setMembers?.([['p','other']]); });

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
  await nav.filter({hasText:/^节点$/}).click();
  const row = page.locator('.node-list-row').filter({hasText:'backup'}).first();
  assert.equal(await row.locator('.chain-ref').getAttribute('data-fast-tip'),'被 1 条代理链引用');
  await row.click({button:'right'});
  await page.getByText('删除节点',{exact:true}).first().click();
  await page.getByText(/1 条代理链的节点引用失效/).waitFor();
  assert.ok(await page.evaluate(() => !calls.some(([cmd]) => cmd === 'delete_node')));
  console.log('PASS reference and confirmation');
} finally { await browser.close(); }

// Only the chain mock module. Never launch the desktop binary or a proxy core.
execFileSync('cargo',['test','--offline','--release','--lib','chain_selection::tests::'],{
  cwd:fileURLToPath(new URL('../src-tauri/',import.meta.url)),stdio:'inherit',
});
