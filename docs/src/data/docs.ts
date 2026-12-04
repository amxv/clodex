export const siteConfig = {
  name: "clodex",
  strapline: "claude.ai and Gemini on your own computer",
  description:
    "Documentation for clodex: Claude Code style Bash, Read and Edit tools for claude.ai and Gemini on your own Mac, Linux or Windows machine, through a relay in your own free Cloudflare account, with a live Liveboard and durable history.",
  repoUrl: "https://github.com/amxv/clodex",
  accentColor: "#c15f3c",
  accentColorDark: "#d97757",
  footerSections: [
    {
      title: "clodex",
      text:
        "claude.ai and Gemini on your own computer: Claude Code style tools through your own relay, with a Liveboard and durable history."
    },
    {
      title: "What this site covers",
      text:
        "Install, Cloudflare setup, daily use, the Liveboard and menu bar, the exact tool contract, the security model, and every command."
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
