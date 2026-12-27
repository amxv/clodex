export const siteConfig = {
  name: "clodex",
  strapline: "The missing filesystem connector for claude.ai and Projects",
  description:
    "Documentation for clodex, the missing filesystem connector for claude.ai and Claude Projects. It lets the Claude you talk to, and the agents it leads, use your own files and shell while you have it on, through a relay in your own free Cloudflare account, with a live Liveboard and durable history. Gemini support is experimental.",
  repoUrl: "https://github.com/amxv/clodex",
  accentColor: "#c15f3c",
  accentColorDark: "#d97757",
  footerSections: [
    {
      title: "clodex",
      text:
        "The missing filesystem connector for claude.ai and Claude Projects. Tell Claude, or the agents it leads, to look on your computer, and switch it off when you're done. Gemini support is experimental."
    },
    {
      title: "What this site covers",
      text:
        "Install, Cloudflare setup, Claude Projects, daily use, the Liveboard and menu bar, the exact tool contract, the security model, and every command."
    },
    {
      title: "Repository",
      linkPrefix: "Source: ",
      linkHref: "https://github.com/amxv/clodex",
      linkLabel: "github.com/amxv/clodex"
    }
  ]
} as const;

export const docCategories = ["Guide", "Reference"] as const;

export const primaryNav = [
  { href: "/docs", label: "Docs" },
  { href: siteConfig.repoUrl, label: "GitHub", external: true }
];
