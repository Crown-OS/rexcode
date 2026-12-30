-- Rexcode's own `/` commands, beside the agent's (crates/ui/src/composer.rs `WorkspaceCommand`, run by shell.rs): each does something in the window rather than goin

local locale = require("@ds/locale")

local M = {}

export type Command = { name: string, detail: string, chat: boolean }

M.CATALOG = {
	{ name = "model", detail = "Rexcode: choose agent, model, and reasoning", chat = false },
	{ name = "new", detail = "Rexcode: start a new conversation", chat = false },
	{ name = "resume", detail = "Rexcode: search and open conversations", chat = false },
	{ name = "settings", detail = "Rexcode: open settings", chat = false },
	{ name = "files", detail = "Rexcode: open project files", chat = true },
	{ name = "terminal", detail = "Rexcode: open a terminal", chat = true },
	{ name = "rename", detail = "Rexcode: rename this conversation", chat = true },
	{ name = "stop", detail = "Rexcode: stop the active run", chat = true },
} :: { Command }

function M.rows(taken: { [string]: boolean }, in_chat: boolean): { any }
	local out = {}
	for _, c in M.CATALOG do
		if c.chat and not in_chat then
			continue
		end
		local name = c.name
		while taken[name] do
			name = `rexcode:{name}`
		end
		table.insert(out, {
			value = name,
			label = `/{name}`,
			detail = locale.s(`chat.rexcode_commands.{c.name}`),
			icon = "command",
			consume = true,
			rexcode = c.name,
		})
	end
	return out
end

function M.of_text(text: string, rows: { any }): string?
	local token = string.match(text, "^/([%w%./_:%-]+)%s*$")
	if not token then
		return nil
	end
	for _, r in rows do
		if r.rexcode and r.value == token then
			return r.rexcode
		end
	end
	return nil
end

function M.run(name: string, session: string?)
	local req: any = require
	if name == "model" then
		req("@app/screens/chat/shared").open_model_picker()
	elseif name == "new" then
		req("@app/screens/shell/route").new_chat()
	elseif name == "resume" then
		req("@app/screens/shell/view").palette:set(true)
	elseif name == "settings" then
		req("@app/screens/shell/route").settings()
	elseif name == "files" then
		req("@app/screens/panel").show_files()
	elseif name == "terminal" then
		req("@app/screens/panel").show_terminal()
	elseif name == "rename" and session then
		req("@app/screens/shell/sidebar").rename(session)
	elseif name == "stop" and session then
		req("@app/screens/chat/store").interrupt(session)
	end
end

return M
