import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import crypto from "node:crypto";
import path from "node:path";
import fs from "node:fs";

function copyIconsAndLocalKeyPlugin() {
  return {
    name: "copy-gapacities-icons-and-local-key",
    closeBundle() {
      const rootIcons = path.resolve(import.meta.dirname, "../src-tauri/icons");
      const outDir = path.resolve(import.meta.dirname, "dist");
      const outIcons = path.join(outDir, "icons");
      fs.mkdirSync(outIcons, { recursive: true });
      for (const name of ["32x32.png", "128x128.png"]) {
        const src = path.join(rootIcons, name);
        if (fs.existsSync(src)) {
          fs.copyFileSync(src, path.join(outIcons, name));
        }
      }

      // If a local gitignored signing key exists, embed ONLY its public key in dist/manifest.json
      // so unpacked and CRX builds always share the same local Extension ID without storing keys in Git.
      const pemPath = path.resolve(import.meta.dirname, "keys/gapacities-clipper.pem");
      const manifestPath = path.join(outDir, "manifest.json");
      if (fs.existsSync(pemPath) && fs.existsSync(manifestPath)) {
        const privPem = fs.readFileSync(pemPath, "utf8");
        const pubDer = crypto.createPublicKey(privPem).export({ type: "spki", format: "der" });
        const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
        manifest.key = pubDer.toString("base64");
        fs.writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");
      }
    },
  };
}

export default defineConfig({
  root: path.resolve(import.meta.dirname),
  base: "./",
  plugins: [react(), copyIconsAndLocalKeyPlugin()],
  build: {
    outDir: path.resolve(import.meta.dirname, "dist"),
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      input: {
        popup: path.resolve(import.meta.dirname, "popup.html"),
        background: path.resolve(import.meta.dirname, "src/background.ts"),
      },
      output: {
        entryFileNames: (chunkInfo) => {
          if (chunkInfo.name === "background") return "background.js";
          return "assets/[name]-[hash].js";
        },
        chunkFileNames: "assets/[name]-[hash].js",
        assetFileNames: "assets/[name]-[hash][extname]",
      },
    },
  },
});
