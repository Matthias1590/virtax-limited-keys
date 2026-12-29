// versions.js <0-3>: one of four ways to change the overview page, in the project's own source.
const fs = require('node:fs');
const site = '/app/src/app/(main)/websites/[websiteId]';
const change = (file, ...pairs) => {
  let text = fs.readFileSync(file, 'utf8');
  for (const [from, to] of pairs) {
    if (!text.includes(from)) throw new Error(`${file}: no ${from}`);
    text = text.replaceAll(from, to);
  }
  fs.writeFileSync(file, text);
};
const chart = '/app/src/components/metrics/PageviewsChart.tsx';
[
  // The chart as lines.
  () => change(chart, ["type: 'bar',", "type: 'line', fill: true, tension: 0.35, pointRadius: 0,"], ['borderWidth: 1,', 'borderWidth: 2,']),
  // The chart first, the numbers under it.
  () => change(`${site}/WebsitePage.tsx`,
    ['      <WebsiteMetricsBar websiteId={websiteId} showChange={true} />\n', ''],
    ['      <WebsitePanels websiteId={websiteId} />', '      <WebsiteMetricsBar websiteId={websiteId} showChange={true} />\n      <WebsitePanels websiteId={websiteId} />'],
    ['minHeight="520px"', 'minHeight="420px"']) || change(chart, ['height="400px"', 'height="300px"']),
  // Each number a card of its own, in colour.
  () => change('/app/src/components/metrics/MetricCard.tsx',
    ["backgroundColor={bordered ? 'surface' : undefined}", "backgroundColor={bordered ? 'surface' : undefined} style={{ background: '#2563eb', color: '#fff' }}"]),
  // Thin bars, other colours, fewer words.
  () => change(chart, ['barPercentage: 0.9', 'barPercentage: 0.45, borderRadius: 6'], ['...colors.chart.visitors,', "backgroundColor: '#0f766e', borderColor: '#0f766e',"], ['...colors.chart.views,', "backgroundColor: '#99e0d6', borderColor: '#99e0d6',"]),
][process.argv[2]]();
