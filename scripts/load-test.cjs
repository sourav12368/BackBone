// Closed-loop load test of the main read pages. Usage:
//   BASE_URL=http://localhost:8080 SESSION_TOKEN=<64 hex> node scripts/load-test.cjs [clients] [rounds]
// Every client requests pages in turn with no think time, so this saturates the server and
// reads as a worst case. It prints p50, p95 and p99 for all requests and p95 per page.
const base = process.env.BASE_URL || 'http://localhost:8080';
const token = process.env.SESSION_TOKEN;
if (!token) { console.error('set SESSION_TOKEN'); process.exit(2); }
const pages = (process.env.PAGES || '/menu,/app/my_work,/app/projects/tasks,/app/leads,/app/people/staff,/app/finance/invoices,/app/payroll,/app/automation/history').split(',');
const clients = Number(process.argv[2] || 200);
const rounds = Number(process.argv[3] || 10);
const all = [];
const per = {};
let bad = 0;
async function client(i) {
  for (let r = 0; r < rounds; r++) {
    const page = pages[(i + r) % pages.length];
    const t = performance.now();
    const res = await fetch(base + page, { headers: { cookie: `__Host-session=${token}` } });
    await res.arrayBuffer();
    const ms = performance.now() - t;
    all.push(ms);
    (per[page] ??= []).push(ms);
    if (res.status !== 200) bad++;
  }
}
const q = (list, p) => { list.sort((a, b) => a - b); return list[Math.min(list.length - 1, Math.floor(list.length * p))].toFixed(0); };
(async () => {
  const start = performance.now();
  await Promise.all(Array.from({ length: clients }, (_, i) => client(i)));
  const secs = (performance.now() - start) / 1000;
  console.log(`clients ${clients} requests ${all.length} non-200 ${bad} ${(all.length / secs).toFixed(0)} req/s p50 ${q(all, .5)} ms p95 ${q(all, .95)} ms p99 ${q(all, .99)} ms`);
  for (const [page, list] of Object.entries(per)) console.log(`  ${page.padEnd(28)} p95 ${q(list, .95)} ms`);
  process.exit(bad ? 1 : 0);
})();
