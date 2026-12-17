import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';
import QRCode from 'qrcode';

if (process.env.CI !== 'true' || !process.env.PLAYWRIGHT_MODULE) throw Error('Use run-ui-tests.ps1');
const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href);
export async function check(test, options = {}) {
  const browser = await chromium.launch();
  const page = await browser.newPage({viewport:{width:960,height:720}});
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(5000);
  const origin = 'http://127.0.0.1:1440';
  await page.route('**/*', route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
  await page.addInitScript(({options, qr}) => {
    const settings = {ui_mode:'pro',locale:'zh',theme:'day',hero_style:'classic',core_type:'singbox',runtime_source:'generated',current_node_id:'a',auto_select:'off',multi_core_enabled:true,protocol_cores:[],extra_inbounds:[],mixed_port:2080,api_port:19090, ...options};
    const profiles = ['a','b'].map(id => ({id,name:'Fixture '+id,source_kind:'url',enabled:id==='a',node_count:3,format:'uri_list'}));
    const nodes = ['a','b','c'].map(id => ({id,name:'Node '+id,protocol:'vless',server:'edge.node',port:443,subscription_id:'a',subscription_name:'Fixture a',tls:{enabled:false},transport:{type:'tcp'},latency_at:1700000000,latency_method:'tcp',latency_ms:id==='a'?45:null,latency_error:id==='b'?'timeout':id==='c'?'connection_failed':null}));
    const sets = Array.from({length:24},(_,i)=>({id:`s${i}`,name:`Rule ${i}`,enabled:true,ownership:'user',strategy:'proxy',dns_strategy:'auto',rules:[],rule_count:0}));
    const bucket = {uploadTotal:4096,downloadTotal:8192,uploadSpeed:120,downloadSpeed:300};
    const connection = {id:'c',host:'example.test',destination:'example.test:443',network:'tcp',process:'mock',rule:'default',node:'Node a',chains:['proxy'],upload:500,download:4000,start:'2026-01-01T00:00:00Z',first_seen:1700000000000,last_seen:1700000000100,closed_at:1700000000100};
    const history = {rows:[connection],cursor:1,reset:true,unchanged:false,removed_ids:[],order_ids:['c'],revision:1,order_revision:1};
    const groups = {enabled:false,ini:'',groups:[]};
    window.calls=[];
    window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
    window.__TAURI_INTERNALS__={metadata:{currentWindow:{label:'main'},currentWebview:{label:'main'}},transformCallback:()=>1,unregisterCallback(){},async invoke(cmd,args={}) {
      window.calls.push([cmd,args]);
      if(cmd==='activate_subscription') for(const p of profiles) p.enabled=p.id===args.id;
      if(cmd==='save_mihomo_groups') Object.assign(groups,args);
      if(cmd==='set_node_core_override') settings.node_core_overrides={[args.id]:args.core};
      if(cmd==='delete_nodes') {for(const id of args.ids){const index=nodes.findIndex(n=>n.id===id);if(index>=0)nodes.splice(index,1);}return args.ids.length;}
      if(cmd==='test_nodes_latency'||cmd==='ping_nodes_latency') {
        const results=nodes.filter(n=>args.ids.includes(n.id)).map(n=>{Object.assign(n,{latency_ms:123,latency_at:1900000000,latency_method:'xray_http',latency_error:null});return {...n,tested_at:n.latency_at,method:n.latency_method};});
        return {results,tested:results.length,ok:results.length,failed:0};
      }
      return structuredClone(({
        get_settings:settings,get_proxy_status:{...settings,running:true,core_state:'running',outbound_mode:'rule',upload_speed:123,download_speed:567,upload_total:456,download_total:789,connections:1},
        list_chains:[],list_pools:[],node_chain_refs:{b:['one'],c:['one','two']},list_all_nodes:nodes,list_node_ids:nodes.map(n=>n.id),list_deleted_nodes:[],list_subscriptions:profiles,activate_subscription:profiles,list_subscription_urls:[],peek_pending_import_urls:[],
        list_rule_sets:sets,get_rule_set:sets.find(s=>s.id===args.id),list_rules:[],get_mihomo_groups:groups,save_mihomo_groups:groups,
        get_core_info:{name:args.kind,version:'1.0',installed:true,source:'bundled'},get_lan_ip:'127.0.0.1',check_exit_ip:{ip:'203.0.113.7',countryCode:'HK',viaProxy:true,source:'mock'},check_ip_metadata:{organization:'Example Hosting',ip:'203.0.113.7',quality:'normal',riskScore:0},
        get_traffic_breakdown:{source:'connections',proxy:bucket,direct:bucket,unclassified:bucket},list_connection_changes:history,list_requests:{entries:[connection],cursor:1},list_request_failures:{entries:[connection],cursor:1},
        'plugin:dialog|open':'mock.png',read_qr_image:qr.image,capture_qr_screen:qr.screen,'plugin:app|version':'1.0.48','plugin:event|listen':1,
      })[cmd] ?? null);
    }};
  },{options,qr:{image:await QRCode.toDataURL('https://example.test/sub',{width:512}),screen:await QRCode.toDataURL('vless://00000000-0000-4000-8000-000000000000@edge.node:443#Mock',{width:512})}});
  try {
    await page.goto(origin);
    const nav = name => page.locator('.topnav-item').getByText(name,{exact:true}).or(page.locator('.topnav-item').filter({hasText:new RegExp(`^${name}$`)})).first().click();
    const call = async cmd => {await page.waitForFunction(cmd=>window.calls.some(([c])=>c===cmd),cmd);return page.evaluate(cmd=>window.calls.filter(([c])=>c===cmd).at(-1)[1],cmd);};
    await test(page,nav,call);
    assert.deepEqual(errors,[]);
  } catch(error) {
    console.error(errors,(await page.locator('body').innerText()).slice(0,600));
    throw error;
  } finally {await browser.close();}
}
