local rexcode = require("./rexcode")("keep-going")

rexcode.service():on("continued", function(e)
	local title = e.chat
	local session = rexcode.sessions()[e.chat]
	if session and session.title then
		title = session.title
	end
	rexcode.toast(`Sent "continue" to {title}.`)
end)
