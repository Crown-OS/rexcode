local rexcode = require("./rexcode")("account-rotate")

local service = rexcode.service()

service:on("rotating", function(e)
	if e.status == "waiting" then
		rexcode.toast(`Claude Code is at {e.remaining}% ({e.window}). Switching to {e.to} when its chats finish.`)
	end
end)

service:on("rotated", function(e)
	rexcode.toast(`Claude Code switched to {e.to}.`)
end)

service:on("stuck", function(e)
	rexcode.toast(`Claude Code is at {e.remaining}% ({e.window}), and no other saved account has more left.`)
end)
