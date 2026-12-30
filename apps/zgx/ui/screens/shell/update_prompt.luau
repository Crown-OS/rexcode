-- The popup a newer Rexcode gets when the app opens: src/about.rs checks GitHub's releases and puts the version it found in `about.prompt` until this answers it.

local ds = require("@ds")
local locale = require("@ds/locale")
local updates = require("@app/screens/shell/updates")
local host = require("@app/screens/settings/host")

local M = {}

M.RELEASES = "https://github.com/Crown-OS/rexcode/releases"

-- It can open under someone typing: what they type in its first moment isn't an answer.
local ARMED_AFTER_MS = 700

local about = ui.shared("about", { app_version = "", available = false })

local function asking(): string?
	local a: any = about:get()
	local version = a and a.prompt
	if version == nil or updates.passed(version) then
		return nil
	end
	return version
end

local function page(version: string): string
	return `{M.RELEASES}/tag/v{version}`
end

M.Prompt = ui.component(function(): Node
	local open = ui.use_state(false)
	local armed = ui.use_state(false)
	local version = ui.use_state("")
	local was_open = false

	ui.effect(function()
		local wanted = asking()
		if wanted then
			version:set(wanted)
		end
		if (wanted ~= nil) == open:peek() then
			return
		end
		armed:set(false)
		open:set(wanted ~= nil)
		if wanted then
			ui.after(ARMED_AFTER_MS, function()
				armed:set(true)
			end)
		end
	end)
	ui.effect(function()
		local now = open:get()
		if was_open and not now then
			updates.later()
		end
		was_open = now
	end)

	local function here(): any
		return about:get() or {}
	end
	local function updates_itself(): boolean
		return here().self_updating == true
	end
	local function failed(): boolean
		return here().flow == "failed" and not updates.updating:get()
	end
	local function body(): string
		local a = here()
		local v = a.flow_version or version:get()
		if updates.updating:get() then
			return locale.s("shell.update_prompt.downloading", { version = v })
		elseif failed() then
			return `{locale.s("shell.update_prompt.failed", { version = v })} {a.flow_error or ""}`
		end
		local mine = if updates_itself() then a.app_version else a.engine_version or a.app_version
		local found = locale.s("shell.update_prompt.found", { version = v, current = mine or "" })
		if a.blocker then
			return `{found} {a.blocker}`
		elseif not updates_itself() then
			return `{found} {locale.s("shell.update_prompt.by_hand")}`
		end
		local n = updates.chats_here()
		return `{found} {if n > 0 then locale.s("shell.update_prompt.restarts_chats", { n = n }) else locale.s("shell.update_prompt.restarts")}`
	end

	return ds.Dialog {
		open = open,
		title = ui.t("shell.update_prompt.title"),
		body = body,
		dismissable = false,
		cancel = ui.t("shell.update_prompt.later"),
		build = function(): Node
			return ui.row {
				w_full = true,
				ds.Link {
					ui.t("shell.update_prompt.whats_new"),
					on_click = function()
						if armed:peek() then
							host.invoke("open_url", page(version:peek()))
						end
					end,
				},
			}
		end,
		confirm = {
			label = function(): string
				if not updates_itself() then
					return locale.s("shell.update_prompt.open_page")
				end
				return locale.s(if failed() then "common.retry" else "shell.updates.update")
			end,
			keep_open = true,
			busy = function(): boolean
				return updates.updating:get()
			end,
			disabled = function(): boolean
				return not armed:get()
			end,
			on_click = function()
				if not updates_itself() then
					host.invoke("open_url", page(version:peek()))
					open:set(false)
					return
				end
				updates.update_here(function(why: string)
					if why ~= "failed" then
						open:set(false)
					end
				end)
			end,
		},
	}
end)

return M
