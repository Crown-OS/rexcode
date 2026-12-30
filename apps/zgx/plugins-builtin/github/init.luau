--!strict

local rexcode = require("./rexcode")("github")
local Badge = require("./badge")
local CardRow = require("./card_row")
local pulls = require("./pulls")(rexcode)
local watch = require("./watch")(rexcode, pulls)
local Viewer = require("./viewer")(rexcode, pulls)
local Board = require("./board")(rexcode, pulls, Viewer)
require("./notices")(rexcode, watch)

rexcode.place {
	at = ".session-title",
	after = function(): Node
		local id = rexcode.need("session").id
		local show_pr = rexcode.live("sidebar_show_pr")
		local pr = watch.pr(id)
		local panel = rexcode.context("panel")
		return ui.show(function(): boolean
			return show_pr() ~= false and pr() ~= nil
		end, Badge {
			words = rexcode,
			pr = pr,
			on_open = function()
				local now = pr()
				if now and panel then
					rexcode.open({ session = id })
					panel.open_tab {
						kind = "github-pr",
						title = if now.title and now.title ~= "" then now.title else `#{now.number}`,
						icon = "pull-request",
						data = { url = now.url, number = now.number, session = id },
					}
				end
			end,
		})
	end,
}

rexcode.place {
	at = ".session-card-end",
	after = function(): Node
		local pr = watch.pr(rexcode.need("session").id)
		return ui.show(function(): boolean
			return pr() ~= nil
		end, CardRow(pr))
	end,
}

local GitSlot = require("./git_slot")(rexcode, watch)
rexcode.place {
	at = "slot:git.branch",
	after = GitSlot.build,
}

require("./git_history")(rexcode, pulls)

rexcode.place {
	at = "slot:rexcode.panel.details",
	after = require("./panel_row")(rexcode, watch),
}

rexcode.tab("github-pr", function(tab: any): Node
	return Viewer { tab = tab }
end)

rexcode.page {
	id = "pulls",
	title = rexcode.t("page.pulls"),
	icon = "pull-request",
	build = function(page: any): Node
		return Board { page = page, panel = rexcode.context("panel") }
	end,
}
