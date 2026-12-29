import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineLoader } from 'vitepress'

export interface DiagramDimensions {
  width: number
  height: number
}

export type DiagramDimensionsMap = Record<string, DiagramDimensions>

declare const data: DiagramDimensionsMap
export { data }

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const diagramsRoot = path.resolve(__dirname, '../../public/diagrams')
const locales = ['en', 'zh'] as const

function parseSvgDimensions(filePath: string): DiagramDimensions | null {
  const fd = fs.openSync(filePath, 'r')
  let head = ''
  try {
    const buffer = Buffer.alloc(1024)
    const bytesRead = fs.readSync(fd, buffer, 0, buffer.length, 0)
    head = buffer.toString('utf8', 0, bytesRead)
  } finally {
    fs.closeSync(fd)
  }

  const widthMatch = head.match(/\bwidth="(\d+(?:\.\d+)?)"/)
  const heightMatch = head.match(/\bheight="(\d+(?:\.\d+)?)"/)
  if (widthMatch && heightMatch) {
    return {
      width: Math.round(Number(widthMatch[1])),
      height: Math.round(Number(heightMatch[1])),
    }
  }

  const viewBoxMatch = head.match(/\bviewBox="[^"]*?(\d+(?:\.\d+)?)\s+(\d+(?:\.\d+)?)"/)
  if (viewBoxMatch) {
    return {
      width: Math.round(Number(viewBoxMatch[1])),
      height: Math.round(Number(viewBoxMatch[2])),
    }
  }

  return null
}

export default defineLoader({
  watch: ['../../public/diagrams/**/*.svg'],
  load(): DiagramDimensionsMap {
    const map: DiagramDimensionsMap = {}

    for (const locale of locales) {
      const dir = path.join(diagramsRoot, locale)
      if (!fs.existsSync(dir)) continue

      for (const file of fs.readdirSync(dir)) {
        if (!file.endsWith('-light.svg')) continue
        const slug = file.slice(0, -'-light.svg'.length)
        const dims = parseSvgDimensions(path.join(dir, file))
        if (dims) {
          map[`${locale}/${slug}`] = dims
        }
      }
    }

    return map
  },
})
