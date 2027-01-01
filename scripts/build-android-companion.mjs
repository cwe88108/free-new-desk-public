import { createHash, randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

/**
 * Offline, zero-Gradle-network APK builder for Free New Desk Android Companion.
 * Uses local JDK 17 + Android SDK Platform/Build-Tools 35 (javac -> D8 -> aapt2 -> zipalign -> apksigner).
 */
const root = path.resolve(import.meta.dirname, '..');
const project = path.join(root, 'native/android-companion');
const pkg = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8'));
const version = pkg.version || '1.8.0';

function findJavaHome() {
  const candidates = [
    process.env.FREE_NEW_DESK_JAVA_HOME,
    process.env.JAVA_HOME,
    'C:\\Program Files\\Microsoft\\jdk-17.0.19.10-hotspot'
  ].filter(Boolean);
  return candidates[0];
}

function findAndroidHome() {
  return process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT || path.join(process.env.LOCALAPPDATA || '', 'Android', 'Sdk');
}

const javaHome = findJavaHome();
const sdk = findAndroidHome();
if (!javaHome || !sdk) {
  throw new Error('Set JAVA_HOME (JDK 17) and ANDROID_HOME (Android SDK with platform 35 & build-tools 35.0.0).');
}

const tools = path.join(sdk, 'build-tools/35.0.0');
const androidJar = path.join(sdk, 'platforms/android-35/android.jar');
const exe = name => name + (process.platform === 'win32' ? '.exe' : '');
const javaTool = name => path.join(javaHome, 'bin', exe(name));
const sdkTool = name => path.join(tools, exe(name));

const releaseDir = path.join(root, 'dist/releases');
const apkOutput = path.join(releaseDir, `Free-New-Desk-Companion-${version}.apk`);
const stagingApk = path.join(root, '.packaging/companion/Free-New-Desk-Companion.apk');
const work = await mkdtemp(path.join(tmpdir(), 'fnd-companion-apk-'));
const signPassword = process.env.FND_COMPANION_KEYSTORE_PASS || randomBytes(24).toString('hex');
const env = { ...process.env, FND_COMPANION_SIGN_PASS: signPassword };

function run(command, args) {
  const result = spawnSync(command, args, { env, stdio: 'inherit', timeout: 120_000 });
  if (result.error || result.status !== 0) {
    throw new Error(`Android Companion APK build failed at ${path.basename(command)} (exit=${result.status})`);
  }
}

async function listFiles(directory, suffix) {
  const result = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const filename = path.join(directory, entry.name);
    if (entry.isDirectory()) result.push(...await listFiles(filename, suffix));
    else if (filename.endsWith(suffix)) result.push(filename);
  }
  return result.sort();
}

try {
  const classes = path.join(work, 'classes');
  const dex = path.join(work, 'dex');
  await mkdir(classes, { recursive: true });
  await mkdir(dex, { recursive: true });
  await mkdir(releaseDir, { recursive: true });
  await mkdir(path.dirname(stagingApk), { recursive: true });

  const libsDir = path.join(project, 'app/libs');
  const libJars = await listFiles(libsDir, '.jar').catch(() => []);
  const cpSep = process.platform === 'win32' ? ';' : ':';
  const compileCp = [androidJar, ...libJars].join(cpSep);
  const sources = await listFiles(path.join(project, 'app/src/main/java'), '.java');
  run(javaTool('javac'), [
    '-encoding', 'UTF-8', '-source', '17', '-target', '17',
    '-cp', compileCp, '-d', classes, ...sources
  ]);

  const classFiles = await listFiles(classes, '.class');
  run(javaTool('java'), [
    '-cp', path.join(tools, 'lib/d8.jar'),
    'com.android.tools.r8.D8',
    '--min-api', '26',
    '--lib', androidJar,
    '--output', dex,
    ...classFiles,
    ...libJars
  ]);

  const manifest = (await readFile(path.join(project, 'app/src/main/AndroidManifest.xml'), 'utf8'))
    .replace('<manifest ', '<manifest package="org.freenewdesk.companion" ');
  const manifestFile = path.join(work, 'AndroidManifest.xml');
  await writeFile(manifestFile, manifest, 'utf8');

  const unsigned = path.join(work, 'unsigned.apk');
  const aligned = path.join(work, 'aligned.apk');
  const versionCode = version.split('.').reduce((acc, part) => acc * 100 + Number(part || 0), 0) || 10800;

  const resDir = path.join(project, 'app/src/main/res');
  const resFiles = await listFiles(resDir, '').catch(() => []);
  const aaptLinkArgs = [
    'link', '-o', unsigned, '-I', androidJar, '--manifest', manifestFile,
    '--min-sdk-version', '26', '--target-sdk-version', '35',
    '--version-code', String(versionCode), '--version-name', version
  ];
  if (resFiles.length > 0) {
    const compiledRes = path.join(work, 'compiled-res.zip');
    run(sdkTool('aapt2'), ['compile', '--dir', resDir, '-o', compiledRes]);
    aaptLinkArgs.push(compiledRes);
  }
  run(sdkTool('aapt2'), aaptLinkArgs);
  const dexFiles = (await listFiles(dex, '.dex')).map(f => path.basename(f));
  run(javaTool('jar'), ['--update', '--file', unsigned, '--no-manifest', '-C', dex, ...dexFiles]);

  // Package JNI native libraries (e.g. libquickjs-android-wrapper.so) into APK lib/<abi>/*.so
  const jniLibsDir = path.join(project, 'app/src/main/jniLibs');
  const soFiles = await listFiles(jniLibsDir, '.so').catch(() => []);
  if (soFiles.length > 0) {
    const jniStage = path.join(work, 'jni-stage');
    for (const soPath of soFiles) {
      const relFromJni = path.relative(jniLibsDir, soPath);
      const target = path.join(jniStage, 'lib', relFromJni);
      await mkdir(path.dirname(target), { recursive: true });
      await writeFile(target, await readFile(soPath));
    }
    run(javaTool('jar'), ['--update', '--file', unsigned, '--no-manifest', '-C', jniStage, 'lib']);
  }

  run(sdkTool('zipalign'), ['-P', '16', '-f', '4', unsigned, aligned]);

  const defaultKeyStore = path.join(project, 'build', 'companion-signing.p12');
  const keyStore = process.env.FND_COMPANION_KEYSTORE || defaultKeyStore;
  const keyAlias = process.env.FND_COMPANION_KEY_ALIAS || 'fnd-companion';
  const passFile = `${keyStore}.pass`;
  await mkdir(path.dirname(keyStore), { recursive: true });
  const ksExists = await readFile(keyStore).then(() => true, () => false);
  let ksPass = process.env.FND_COMPANION_KEYSTORE_PASS || '';
  if (!ksPass) {
    ksPass = await readFile(passFile, 'utf8').then(s => s.trim(), () => '');
  }
  if (!ksPass && !ksExists) {
    ksPass = signPassword;
    await writeFile(passFile, `${ksPass}\n`, { encoding: 'utf8', mode: 0o600 });
  }
  if (!ksPass && ksExists) {
    throw new Error(`Keystore ${keyStore} exists without FND_COMPANION_KEYSTORE_PASS or ${path.basename(passFile)}.`);
  }
  env.FND_COMPANION_SIGN_PASS = ksPass;
  if (!ksExists) {
    run(javaTool('keytool'), [
      '-genkeypair', '-keystore', keyStore, '-storetype', 'PKCS12', '-alias', keyAlias,
      '-keyalg', 'RSA', '-keysize', '2048', '-validity', '3650',
      '-dname', 'CN=Free New Desk Companion, O=Free New Desk',
      '-storepass:env', 'FND_COMPANION_SIGN_PASS', '-keypass:env', 'FND_COMPANION_SIGN_PASS'
    ]);
  }
  run(javaTool('java'), [
    '-jar', path.join(tools, 'lib/apksigner.jar'), 'sign',
    '--ks', keyStore, '--ks-key-alias', keyAlias,
    '--ks-pass', 'env:FND_COMPANION_SIGN_PASS',
    '--out', apkOutput, aligned
  ]);
  run(javaTool('java'), ['-jar', path.join(tools, 'lib/apksigner.jar'), 'verify', '--verbose', apkOutput]);

  const apkBytes = await readFile(apkOutput);
  await writeFile(stagingApk, apkBytes);
  const sha256 = createHash('sha256').update(apkBytes).digest('hex');
  await writeFile(`${apkOutput}.sha256`, `${sha256}  ${path.basename(apkOutput)}\n`, 'utf8');
  console.log(`Built Android Companion APK: ${apkOutput}`);
  console.log(`Staged APK: ${stagingApk}`);
  console.log(`Size: ${apkBytes.length} bytes | SHA-256: ${sha256}`);
} finally {
  delete env.FND_COMPANION_SIGN_PASS;
  await rm(work, { recursive: true, force: true }).catch(() => undefined);
}
