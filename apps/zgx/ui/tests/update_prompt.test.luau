local DIALOG = 'role:dialog "Update available"'

local function set(app: any, fields: { [string]: any })
	local now: { [string]: any } = { app_version = "0.4.0", self_updating = true, flow = "idle", available = true, latest = "0.5.0", prompt = "0.5.0" }
	for k, v in fields do
		now[k] = if v == "none" then nil else v
	end
	app:set_state("about", now)
	app:frames(20)
end

local function pass(app: any, ms: number)
	app:wait('"never shown, only waited past"', { timeout_ms = ms })
	app:frames(4)
end

local function open(fields: { [string]: any }): any
	local app = mount("update_prompt_fixture.luau")
	app:resize(1000, 700)
	set(app, fields)
	pass(app, 900)
	expect(app:error()).to_be_nil()
	return app
end

local function up(app: any): boolean
	return app:has(DIALOG) and app:tree(DIALOG):match("^[^\n]*"):find("hidden") == nil
end

local function says(app: any, words: string): boolean
	return app:has(`{DIALOG} >> "{words}"`)
end

local function asked(app: any): string
	return table.concat((app:state("test_prompt_calls") :: any) or {}, ",")
end

test("nothing newer: no popup", function()
	local app = open({ prompt = "none", available = false })
	expect(up(app)).to_be(false)
end)

test("a newer version found later in the run waits on the top bar, with no popup", function()
	local app = open({ prompt = "none" })
	expect(up(app)).to_be(false)
end)

test("a newer version at launch asks, and says what updating does", function()
	local app = open({})
	expect(up(app)).to_be(true)
	expect(says(app, "Rexcode 0.5.0 is out. You have 0.4.0. Rexcode downloads it, then restarts to finish.")).to_be(true)
end)

test("one press updates: it downloads and restarts, saying so meanwhile", function()
	local app = open({})
	app:click(`{DIALOG} >> role:button "Update"`)
	app:frames(4)
	expect(asked(app)).to_be("about.apply:restart=true")
	set(app, { flow = "downloading", flow_version = "0.5.0" })
	expect(says(app, "Downloading Rexcode 0.5.0. Rexcode restarts by itself when it's done.")).to_be(true)
	expect(up(app)).to_be(true)
end)

test("a press in its first moment isn't an answer", function()
	local app = mount("update_prompt_fixture.luau")
	app:resize(1000, 700)
	app:set_state("about", { app_version = "0.4.0", self_updating = true, flow = "idle", available = true, latest = "0.5.0", prompt = "0.5.0" })
	app:frames(3)
	expect(app:tree(`{DIALOG} >> role:button "Update"`)).to_contain("disabled")
	expect(asked(app)).to_be("")
	pass(app, 900)
	expect(app:tree(`{DIALOG} >> role:button "Update"`)).never.to_contain("disabled")
end)

test("Later closes it and tells the app, also while it downloads", function()
	local app = open({})
	app:click(`{DIALOG} >> role:button "Later"`)
	pass(app, 300)
	expect(up(app)).to_be(false)
	expect(asked(app)).to_be("about.later")

	app = open({})
	app:click(`{DIALOG} >> role:button "Update"`)
	set(app, { flow = "downloading", flow_version = "0.5.0" })
	app:click(`{DIALOG} >> role:button "Later"`)
	pass(app, 300)
	expect(up(app)).to_be(false)
	expect(asked(app)).to_be("about.apply:restart=true,about.later")
end)

test("a failed download says why and can be tried again", function()
	local app = open({})
	app:click(`{DIALOG} >> role:button "Update"`)
	set(app, { flow = "failed", flow_version = "0.5.0", flow_error = "checksum mismatch" })
	app:set_state("test_prompt_refusal", "failed")
	app:frames(10)
	expect(up(app)).to_be(true)
	expect(says(app, "Couldn't install Rexcode 0.5.0. checksum mismatch")).to_be(true)
	app:set_state("test_prompt_refusal", "")
	app:click(`{DIALOG} >> role:button "Try again"`)
	app:frames(4)
	expect(asked(app)).to_be("about.apply:restart=true,about.apply:restart=true")
end)

test("a copy that can't replace itself opens the release's page", function()
	local app = open({ self_updating = false, engine_version = "0.4.1" })
	expect(says(app, "Rexcode 0.5.0 is out. You have 0.4.1. This copy can't update itself, so get the new one from its release page.")).to_be(true)
	app:click(`{DIALOG} >> role:button "Open release page"`)
	pass(app, 300)
	expect(asked(app)).to_be("open_url:https://github.com/Crown-OS/rexcode/releases/tag/v0.5.0,about.later")
	expect(up(app)).to_be(false)
end)

test("a version skipped from the top bar isn't asked about", function()
	local app = mount("update_prompt_fixture.luau")
	app:resize(1000, 700)
	app:set_state("shell_updates_skipped", { ["here:rexcode"] = "0.5.0" })
	set(app, {})
	expect(up(app)).to_be(false)
end)
