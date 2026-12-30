ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local host = require("@app/screens/settings/host") :: any
local Prompt = require("@app/screens/shell/update_prompt")

local calls = ui.state("test_prompt_calls", {} :: { string })
local refusal = ui.state("test_prompt_refusal", "")
local function heard(name: string, arg: any?)
	local now = table.clone(calls:peek())
	table.insert(now, if type(arg) == "table" then `{name}:restart={arg.restart}` elseif arg then `{name}:{arg}` else name)
	calls:set(now)
end
host.invoke = heard
-- What about.apply answers with: nothing while it's `""` (it's still at it, or the app is restarting), else that refusal.
host.call = function(name: string, arg: any?): any
	heard(name, arg)
	return {
		after = function(_: any, _: any, refused: any)
			ui.effect(function()
				if refusal:get() ~= "" then
					refused({ message = refusal:peek() })
				end
			end)
		end,
	}
end

return ui.column {
	w_full = true,
	h_full = true,
	Prompt.Prompt(),
}
