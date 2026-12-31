// 在仓库根目录运行 node scripts/third-party-notices.mjs [--check]。
// 只读已安装的依赖，不联网，不把本机路径或包管理器的作者字段写进声明。
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const target = 'x86_64-unknown-linux-gnu';
const output = 'THIRD_PARTY_NOTICES.txt';
const read = (file) => readFileSync(file, 'utf8').replaceAll('\r\n', '\n');
const run = (cmd, ...args) => execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
const packages = new Map();
const notices = [];

// metadata 也包含未启用的可选依赖。用实际发布目标的依赖树筛选，保留构建依赖和过程宏。
const cargo = (...args) => run('cargo', ...args, '--locked', '--offline');
const tree = cargo('tree', '-p', 'mt-server', '--target', target, '-e', 'normal,build', '--prefix', 'none');
const used = new Set(tree.trim().split('\n').map(line => line.split(' ').slice(0, 2).join(' ')));
const metadata = JSON.parse(cargo('metadata', '--format-version', '1', '--filter-platform', target));
for (const pkg of metadata.packages) {
  if (!used.delete(pkg.name + ' v' + pkg.version) || metadata.workspace_members.includes(pkg.id)) continue;
  packages.set(`cargo ${pkg.name}@${pkg.version}`, {
    name: pkg.name, dir: dirname(pkg.manifest_path), license: pkg.license,
  });
}
if (used.size) throw new Error('无法匹配 Cargo 依赖 ' + [...used].join(', '));
const rustCount = packages.size;

const modules = 'web/node_modules';
if (read('web/pnpm-lock.yaml') !== read(join(modules, '.pnpm/lock.yaml'))) {
  throw new Error('请先运行 pnpm --dir web install --frozen-lockfile');
}
function addWeb(dir) {
  const { name, version, license } = JSON.parse(read(join(dir, 'package.json')));
  packages.set(`npm ${name}@${version}`, { name, version, dir, license });
}
const prod = JSON.parse(run('pnpm', '--dir', 'web', 'licenses', 'list', '--prod', '--json'));
for (const pkg of Object.values(prod).flat()) {
  for (const path of pkg.paths) addWeb(path);
}
const webCount = packages.size - rustCount;
// 生产 CSS 和打包后的辅助代码也来自开发依赖。
addWeb(join(modules, 'tailwindcss'));
addWeb(join(modules, 'vite'));
addWeb(join(dirname(realpathSync(join(modules, 'vite'))), 'rolldown'));

// 收集包根目录的许可文件和子组件声明。只合并正文（含版权行）相同的文本。
const documents = new Map();
function include(label, body) {
  const text = body.replace(/[ \t]+$/gm, '').trim();
  if (!text || text.includes('\0')) throw new Error('无效的声明文件 ' + label);
  const key = text.replace(/\s+/g, ' ');
  if (!documents.has(key)) documents.set(key, { text, labels: [] });
  documents.get(key).labels.push(label);
}
const licenseFile = /^(?:licen[cs]es?|unlicense|copying|copyright(?:notice)?|notice|authors|patents|third-party-license)(?:[._-].*)?$/i;
const extra = {
  'chrono-tz': ['tz/LICENSE'],
  'regex-syntax': ['src/unicode_tables/LICENSE-UNICODE'],
  'tracing-core': ['src/spin/LICENSE'],
  ring: ['src/polyfill/once_cell/LICENSE-MIT', 'src/polyfill/once_cell/LICENSE-APACHE', 'third_party/fiat/LICENSE'],
};

// ring 和 rustls-webpki 的部分 ISC 署名只出现在各源文件的文件头。
function includeISC(label, dir) {
  const headers = new Set();
  for (const file of readdirSync(dir, { recursive: true })) {
    if (!/\.(rs|c|h|S)$/.test(file)) continue;
    const header = read(join(dir, file)).split(/\n\s*\n/, 1)[0];
    if (header.includes('Permission to use, copy, modify')) {
      const text = header.replace(/^ *(?:\/\/|\/\*|\*) ?/gm, '').replace(/ *\*\/$/gm, '');
      if (!text.includes('PERFORMANCE OF THIS SOFTWARE.')) throw new Error('请检查 ISC 声明 ' + file);
      headers.add(text);
    }
  }
  for (const text of [...headers].sort()) include(label + ' / ISC source headers', text);
}

const ids = [...packages.keys()].sort();
for (const id of ids) {
  const { dir, name, license } = packages.get(id);
  if (!license || typeof license !== 'string') throw new Error('请核对许可类型 ' + id);
  const label = `${id} (${license})`;
  const files = [...(extra[name] ?? [])];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!licenseFile.test(entry.name)) continue;
    if (entry.isFile()) files.push(entry.name);
    if (entry.isDirectory()) {
      for (const file of readdirSync(join(dir, entry.name))) files.push(entry.name + '/' + file);
    }
  }
  if (name === 'ring' || name === 'rustls-webpki') includeISC(label, dir);
  for (const file of files.sort()) {
    const text = read(join(dir, file));
    if (/^notice\b/i.test(file)) notices.push(text.trim());
    include(label + ' / ' + file, text);
  }
  if (files.some(file => /^(?:licen[cs]e|copying|unlicense)/i.test(file))) continue;

  // 这些版本没有单独的许可文件。升级时必须重新确认来源。
  if (id === 'npm is-mobile@5.0.0') {
    include(label + ' / README.md', read(join(dir, 'README.md')).split('## License\n')[1] ?? '');
  } else if (id === 'npm @ant-design/icons-svg@4.6.0' || id === 'npm react-compiler-runtime@1.0.0') {
    // 同一上游仓库根目录的 MIT 许可，分别随 @ant-design/icons 和 react 发布。
    const sibling = name === '@ant-design/icons-svg' ? '@ant-design/icons' : 'react';
    include(label + ' / upstream LICENSE', read(join(modules, sibling, 'LICENSE')));
  } else if (id === 'cargo asn1-rs-impl@0.2.0') {
    include(label + ' / Apache-2.0 option', read('LICENSE'));
  } else {
    throw new Error('缺少许可原文，请人工核对 ' + id);
  }
}

const header = `mtable — Third-party notices

Generated by scripts/third-party-notices.mjs. Search for a package name to
find its notices. Each text follows the list of packages and files it covers.
License expressions are from package metadata. Some upstream distributions
contain additional terms for individual files or bundled components.

Scope
  mt-server for ${target} — ${rustCount} Cargo packages including build dependencies
  Web and report — ${webCount} production npm packages plus Tailwind CSS, Vite and Rolldown

This inventory may include code removed during compilation or bundling.
Rust standard library contributors retain their copyrights. The library is
generally available under Apache-2.0 or MIT. For exceptions and full notices
see share/doc/rust/COPYRIGHT-library.html in the Rust toolchain.
For Debian packages in container images see /usr/share/doc/<package>/copyright.

Package index
-------------
${ids.map(id => id.padEnd(52) + packages.get(id).license).join('\n')}

License texts and attributions`;
const sections = [...documents.values()].map(({ labels, text }) =>
  '='.repeat(76) + '\n' + labels.join('\n') + '\n\n' + text);
const result = [header, ...sections].join('\n\n') + '\n';
const notice = read('NOTICE');
for (const text of notices) {
  if (!notice.includes(text)) throw new Error('请同步 NOTICE 中的上游声明 ' + text.split('\n')[0]);
}
if (process.argv.includes('--check')) {
  if (read(output) !== result) throw new Error('声明已过期，请运行 node scripts/third-party-notices.mjs');
} else {
  writeFileSync(output, result);
}
if (process.argv.includes('--inventory')) {
  const web = ids.filter(id => id.startsWith('npm ')).map(id => {
    const { name, version } = packages.get(id);
    return { name, version };
  });
  mkdirSync('target', { recursive: true });
  writeFileSync('target/web-packages.json', JSON.stringify(web) + '\n');
}
console.log(`${output} — ${rustCount} Cargo, ${webCount} npm production, ${packages.size - webCount - rustCount} web tools`);
