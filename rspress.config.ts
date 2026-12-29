import { defineConfig } from "@rspress/core";

// A plain view of the docs for work on them here: the Markdown files in
// docs, which is where Rspress looks by default. gage.io builds the same
// files into its own site, with its own theme.
export default defineConfig({
  title: "Gage",
  route: {
    cleanUrls: true,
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
            { text: "Add computers", link: "/add-computers" },
            { text: "Topologies", link: "/topologies" },
          ],
        },
        {
          text: "Topics",
          items: [
            { text: "Hub", link: "/topics/hub" },
            { text: "Authentication", link: "/topics/authentication" },
            { text: "Tray", link: "/topics/tray" },
          ],
        },
        {
          text: "Commands",
          items: [
            { text: "gage init", link: "/commands/init" },
            { text: "gage status", link: "/commands/status" },
            { text: "gage hub", link: "/commands/hub" },
            { text: "gage join, leave", link: "/commands/join" },
            { text: "gage session", link: "/commands/session" },
            { text: "gage source", link: "/commands/source" },
            { text: "gage query", link: "/commands/query" },
            { text: "gage mcp", link: "/commands/mcp" },
            { text: "gage connector", link: "/commands/connector" },
            { text: "gage config", link: "/commands/config" },
            { text: "gage tray", link: "/commands/tray" },
            { text: "gage upgrade", link: "/commands/upgrade" },
            { text: "gage uninstall", link: "/commands/uninstall" },
          ],
        },
        {
          text: "Reference",
          items: [
            { text: "Directory layout", link: "/reference/directory-layout" },
          ],
        },
      ],
    },
  },
});
