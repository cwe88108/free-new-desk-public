import {app} from 'electron';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';

// The edition is fixed by packaged metadata, never by an environment variable.
const metadata=JSON.parse(readFileSync(join(app.getAppPath(),'package.json'),'utf8')) as {fndDistribution?:string;fndPrivateRepository?:string};
export const privateDistribution=metadata.fndDistribution==='private';
export const windowsAppId=privateDistribution?'org.free-new-desk.private':'org.free-new-desk.desktop';
export const profileDirectory=privateDistribution?'free-new-desk-private':'free-new-desk-public';
const privateRepository=metadata.fndPrivateRepository ?? '';
if(privateDistribution&&!/^[A-Za-z0-9-]+\/[A-Za-z0-9_.-]+$/.test(privateRepository))throw new Error('Private build is missing its GitHub repository metadata');
export const repositoryPath=privateDistribution?privateRepository:'cwe88108/free-new-desk-public';
export const releasesUrl=`https://github.com/${repositoryPath}/releases`;
