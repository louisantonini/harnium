import { join } from 'node:path'

export const hostFolder = home => join(home,
  process.platform === 'darwin' ? 'Library/Application Support/Harnium' : '.local/state/harnium')

export const hello = JSON.stringify({ op: 'hello', protocolVersion: 1 }) + '\n'
