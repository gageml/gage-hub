import { defineConfig } from "@rspress/core";

// A plain view of the docs for work on them here. gage.io builds the same
// Markdown files into its own site, with its own theme.
export default defineConfig({
  root: __dirname,
  title: "Gage",
  route: {
    cleanUrls: true,
    extensions: [".md", ".mdx"],
    exclude: ["node_modules/**", "doc_build/**"],
  },
  themeConfig: {
    sidebar: {
      "/": [
        {
          text: "Introduction",
          items: [
            { text: "Get started", link: "/" },
            { text: "Install", link: "/install" },
            { text: "Manual setup", link: "/manual-setup" },
          ],
        },
        {
          text: "Topics",
          items: [{ text: "Hub", link: "/topics/hub" }],
        },
        {
          text: "Commands",
          items: [{ text: "gage init", link: "/commands/init" }],
        },
      ],
    },
  },
});
