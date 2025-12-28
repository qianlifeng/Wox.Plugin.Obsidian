import * as path from "path"
import { resolve } from "path"
import { Context, PublicAPI, Query, Result, WoxImage, WoxPreview } from "@wox-launcher/wox-plugin"
import os from "os"
import * as fs from "fs/promises"
import PinyinMatch from "pinyin-match"
import open from "open"

export interface VaultFile {
  path: string
  name: string
  vault: string
  mtime: number
}

let api: PublicAPI
let files: VaultFile[] = []

async function getFilesRecursive(dir: string): Promise<string[]> {
  const dirEnts = await fs.readdir(dir, { withFileTypes: true })
  const files: Awaited<string[] | string>[] = await Promise.all(
    dirEnts.map(dirent => {
      const res = resolve(dir, dirent.name)
      return dirent.isDirectory() ? getFilesRecursive(res) : res
    })
  )
  return Array.prototype.concat(...files)
}

async function getVaultPaths(ctx: Context) {
  const vaults: string[] = []
  let obsidianConfigPath = ""
  if (process.platform === "win32") {
    // eslint-disable-next-line @typescript-eslint/ban-ts-comment
    // @ts-ignore
    obsidianConfigPath = path.join(process.env.APPDATA, "obsidian", "obsidian.json")
  }
  if (process.platform === "darwin") {
    obsidianConfigPath = path.join(os.homedir(), "Library", "Application Support", "obsidian", "obsidian.json")
  }
  if (obsidianConfigPath == "") {
    await api.Log(ctx, "Error", `Unsupported platform: ${process.platform}`)
    return
  }

  await api.Log(ctx, "Info", `Obsidian config path: ${obsidianConfigPath}`)
  //read config
  const config = await fs.readFile(obsidianConfigPath, "utf8")
  const configJson = JSON.parse(config)
  //get vaults
  for (const key of Object.keys(configJson["vaults"])) {
    const vaultPath = configJson["vaults"][key]["path"]
    vaults.push(vaultPath)
  }

  return vaults
}

async function indexVaults(ctx: Context) {
  files = []
  const vaults = await getVaultPaths(ctx)
  if (vaults === undefined) {
    return
  }

  for (const vaultPath of vaults) {
    const filesInVault = await getFilesRecursive(vaultPath)
    for (const file of filesInVault) {
      const stat = await fs.stat(file)
      files.push({
        path: file,
        name: path.basename(file),
        vault: path.basename(vaultPath),
        mtime: stat.mtimeMs
      })
    }
  }

  await api.Log(ctx, "Info", `Indexed ${files.length} files`)
}

async function buildMarkdownPreview(file: VaultFile): Promise<WoxPreview> {
  try {
    const ext = path.extname(file.path).toLowerCase()
    const imageExts = new Set([".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".svg", ".tiff", ".heic", ".ico"])
    if (imageExts.has(ext)) {
      return {
        PreviewType: "image",
        PreviewData: `absolute:${file.path}`,
        PreviewProperties: {}
      } as WoxPreview
    }

    if (ext === ".pdf") {
      return {
        PreviewType: "file",
        PreviewData: file.path,
        PreviewProperties: {}
      } as WoxPreview
    }

    if (ext === ".md") {
      const raw = await fs.readFile(file.path, "utf8")
      const baseDir = path.dirname(file.path)

      // parse front-matter
      let body = raw
      const previewProps: Record<string, string> = {}
      const fmMatch = raw.match(/^---\s*[\r\n]+([\s\S]*?)\r?\n---\s*[\r\n]?/)
      if (fmMatch) {
        const fmText = fmMatch[1]
        body = raw.slice(fmMatch[0].length)
        for (const line of fmText.split(/\r?\n/)) {
          const trimmed = line.trim()
          if (!trimmed || trimmed.startsWith("#")) continue
          const parts = trimmed.split(/:(.+)/)
          if (parts.length >= 2) {
            const key = parts[0].trim()
            const value = parts[1].trim().replace(/^"|"$/g, "")
            if (key.toLowerCase() === "title") continue

            previewProps[key] = value
          }
        }
      }

      const toAbsolute = (p: string) => {
        if (p.startsWith("http://") || p.startsWith("https://") || p.startsWith("file://")) return p
        if (path.isAbsolute(p)) return p
        return path.resolve(baseDir, p)
      }

      const obsidianConverted = body.replace(/!\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g, (_, name: string, alt?: string) => {
        const match = files.find(f => f.name === name || f.path.endsWith("/" + name) || f.path.endsWith(name))
        const abs = match ? match.path : toAbsolute(name)
        return `![${alt ?? name}](${abs})`
      })

      const converted = obsidianConverted.replace(/!\[[^\]]*\]\(([^)]+?)(?:\s+"[^"]*")?\)/g, (m: string, link: string) => {
        const trimmedLink = link.trim()
        const abs = toAbsolute(trimmedLink)
        return m.replace(`(${trimmedLink}`, `(${abs}`)
      })

      return {
        PreviewType: "markdown",
        PreviewData: converted,
        PreviewProperties: previewProps
      } as WoxPreview
    }

    return {
      PreviewType: "file",
      PreviewData: `${file.path}`,
      PreviewProperties: {}
    } as WoxPreview
  } catch {
    return {
      PreviewType: "file",
      PreviewData: `${file.path}`,
      PreviewProperties: {}
    } as WoxPreview
  }
}

export const obsidian = {
  init: async (ctx: Context, publicAPI: PublicAPI) => {
    api = publicAPI
    await indexVaults(ctx)
  },
  query: async (ctx: Context, query: Query): Promise<Result[]> => {
    let matchedFiles: VaultFile[] = []

    if (query.Search === "") {
      // return recently edited files
      matchedFiles = files
        .filter(file => file.name.toLowerCase().endsWith(".md"))
        .sort((a, b) => b.mtime - a.mtime)
        .slice(0, 10)
    } else {
      // search and filter files
      for (const file of files) {
        const matchResult = PinyinMatch.match(file.name, query.Search)
        if (matchResult !== false) {
          matchedFiles.push(file)
        }
      }
    }

    const results: Result[] = []
    for (const file of matchedFiles) {
      results.push({
        Title: file.name,
        SubTitle: new Date(file.mtime).toLocaleString(),
        Icon: { ImageType: "relative", ImageData: "images/app.png" } as WoxImage,
        Preview: await buildMarkdownPreview(file),
        Tails: [
          {
            Type: "text",
            Text: path.basename(path.dirname(file.path))
          }
        ],
        Actions: [
          {
            Name: "Open",
            Icon: { ImageType: "emoji", ImageData: "▶️" } as WoxImage,
            Action: async () => {
              const url = `obsidian://open?vault=${encodeURIComponent(file.vault)}&file=${encodeURIComponent(file.name)}`
              await api.Log(ctx, "Info", `Opening ${url}`)
              await open(url)
            }
          },
          {
            Name: "Open Containing Folder",
            Icon: { ImageType: "emoji", ImageData: "📁" } as WoxImage,
            Action: async () => {
              const folderPath = path.dirname(file.path)
              await api.Log(ctx, "Info", `Opening folder ${folderPath}`)
              await open(folderPath)
            }
          },
          {
            Name: "Copy File Path",
            Icon: { ImageType: "emoji", ImageData: "📋" } as WoxImage,
            Action: async () => {
              await api.Log(ctx, "Info", `Copying file path ${file.path} to clipboard`)
              await api.Copy(ctx, { type: "text", text: file.path })
            }
          }
        ]
      })
    }
    return results
  }
}
