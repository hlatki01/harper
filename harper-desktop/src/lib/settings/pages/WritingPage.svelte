<script lang="ts">
import { Checkbox, CheckIcon, Input, Select, SettingRow } from 'components';
import { onMount } from 'svelte';
import { Client, type LlmConfig } from '$lib/client';
import Learned from '../components/Learned.svelte';

let llm: LlmConfig = {
	enabled: false,
	learn_style: false,
	provider: 'ollama',
	url: '',
	model: '',
	claude_model: '',
	instructions: '',
};
// Text fields edit these copies; a change saves them into `llm`.
let model = '';
let claudeModel = '';
let url = '';
let instructions = '';
// The key is write-only: this window learns whether one is saved, never its value.
let apiKey = '';
let hasApiKey = false;
let hasCli = true;
let cliToken = '';
let hasCliToken = false;
let tokenStatus = '';
let keyStatus = '';
let isLoading = true;
let status = '';
onMount(async () => {
	try {
		llm = await Client.getLlmConfig();
		model = llm.model;
		claudeModel = llm.claude_model;
		url = llm.url;
		hasApiKey = await Client.hasClaudeApiKey();
		hasCli = await Client.hasClaudeCli();
		hasCliToken = await Client.hasClaudeCliToken();
		instructions = llm.instructions;
	} catch (error) {
		status = `Unable to load the writing settings: ${error}`;
	} finally {
		isLoading = false;
	}
});

async function save(next: LlmConfig) {
	const previous = llm;
	llm = next;
	status = '';

	try {
		await Client.setLlmConfig(next);
	} catch (error) {
		llm = previous;
		status = `Unable to save LLM settings: ${error}`;
	}
}

async function saveApiKey() {
	// An emptied field keeps the saved key: clearing it by accident must not delete the key.
	if (!apiKey.trim()) return;
	keyStatus = 'Checking the key...';
	try {
		await Client.setClaudeApiKey(apiKey);
		keyStatus = 'Key accepted and saved in the Keychain.';
		apiKey = '';
	} catch (error) {
		keyStatus = `${error}`;
	}
	hasApiKey = await Client.hasClaudeApiKey();
}

async function saveCliToken() {
	// An emptied field keeps the saved token, like the API key.
	if (!cliToken.trim()) return;
	tokenStatus = 'Checking the token...';
	try {
		await Client.setClaudeCliToken(cliToken);
		tokenStatus = 'Token accepted and saved in the Keychain.';
		cliToken = '';
	} catch (error) {
		tokenStatus = `${error}`;
	}
	hasCliToken = await Client.hasClaudeCliToken();
}
</script>

<section>
        <div class="stanza">
          <div class="eyebrow">Fix the whole text</div>
          <p class="section-copy">
            When you stop typing a text that has mistakes, Harper shows the whole text corrected
            above it. Press Tab to accept or Esc to cancel. Harper's rules write the correction
            unless an LLM is turned on below. With the LLM on, selecting two or more words in
            an editor also shows them corrected, with a button to rewrite them in your tone.
          </p>
          <SettingRow top>
            <strong>Use an LLM</strong>
            <p>
              Sends each text that has mistakes, and each text you select in an editor, to the LLM
              chosen below.
              {#if llm.provider === 'claude'}
                With Claude, those texts leave this Mac: they go to Anthropic over the internet,
                and each one is charged to your API key.
              {:else if llm.provider === 'claude_cli'}
                With Claude, those texts leave this Mac: they go to Anthropic over the internet,
                through the Claude Code installed here, and count toward that account's usage.
              {:else}
                Keep the Ollama server on this Mac so your text stays on it.
              {/if}
            </p>
            <Checkbox
              slot="control"
              appearance="settings"
              checked={llm.enabled}
              disabled={isLoading}
              on:click={() => save({ ...llm, enabled: !llm.enabled })}
            >
              {#if llm.enabled}<CheckIcon className="control-icon" />{/if}
            </Checkbox>
          </SettingRow>
          <div class="inline-row">
            <label for="llm-provider">Runs on:</label>
            <Select
              unstyled
              id="llm-provider"
              class="select wide"
              disabled={isLoading}
              value={llm.provider}
              on:change={(event) =>
                save({
                  ...llm,
                  provider: (event.detail.currentTarget as HTMLSelectElement)
                    .value as LlmConfig['provider'],
                })}
            >
              <option value="ollama">This Mac (Ollama)</option>
              <option value="claude_cli">Claude (Claude Code login)</option>
              <option value="claude">Claude (API key)</option>
            </Select>
          </div>
          {#if llm.provider !== 'ollama'}
            <div class="inline-row">
              <label for="llm-claude-model">Model:</label>
              <Input
                unstyled
                id="llm-claude-model"
                class="select"
                type="text"
                disabled={isLoading}
                bind:value={claudeModel}
                on:change={() => save({ ...llm, claude_model: claudeModel.trim() })}
              />
            </div>
            {#if llm.provider === 'claude_cli'}
            <p class="result-summary">
              {hasCli
                ? 'Uses the Claude Code installed on this Mac and its login. No API key is needed.'
                : 'Claude Code was not found on this Mac. Install it and log in with "claude" in a terminal.'}
            </p>
            <div class="inline-row">
              <label for="llm-cli-token">Token:</label>
              <Input
                unstyled
                id="llm-cli-token"
                class="select"
                type="password"
                autocomplete="off"
                placeholder={hasCliToken ? 'Saved. Paste a new token to replace it' : 'Optional: paste a "claude setup-token" token'}
                disabled={isLoading || !hasCli}
                bind:value={cliToken}
                on:change={saveCliToken}
              />
            </div>
            <p class="result-summary">
              {tokenStatus ||
                (hasCliToken
                  ? 'A one-year token is saved in the macOS Keychain and used in place of the login.'
                  : 'The login can expire. Run "claude setup-token" in a terminal and paste its one-year token here to avoid that.')}
            </p>
            {:else}
            <div class="inline-row">
              <label for="llm-api-key">API key:</label>
              <Input
                unstyled
                id="llm-api-key"
                class="select"
                type="password"
                autocomplete="off"
                placeholder={hasApiKey ? 'Saved. Type a new key to replace it' : 'Paste your Claude API key'}
                disabled={isLoading}
                bind:value={apiKey}
                on:change={saveApiKey}
              />
            </div>
            <p class="result-summary">
              {keyStatus ||
                (hasApiKey
                  ? 'A key is saved in the macOS Keychain.'
                  : 'No key saved yet: Harper\'s rules write the corrections until you add one.')}
            </p>
            {/if}
          {:else}
            <div class="inline-row">
              <label for="llm-model">Model:</label>
              <Input
                unstyled
                id="llm-model"
                class="select"
                type="text"
                disabled={isLoading}
                bind:value={model}
                on:change={() => save({ ...llm, model: model.trim() })}
              />
            </div>
            <div class="inline-row">
              <label for="llm-url">Ollama server:</label>
              <Input
                unstyled
                id="llm-url"
                class="select"
                type="text"
                disabled={isLoading}
                bind:value={url}
                on:change={() => save({ ...llm, url: url.trim() })}
              />
            </div>
          {/if}
          <div class="inline-row">
            <label for="llm-instructions">Tone:</label>
            <Input
              unstyled
              id="llm-instructions"
              class="select"
              type="text"
              placeholder="e.g. friendly and concise"
              disabled={isLoading}
              bind:value={instructions}
              on:change={() => save({ ...llm, instructions: instructions.trim() })}
            />
          </div>
          <p class="section-copy">
            Corrections only fix mistakes. The tone is used when you select a text and click
            "Rewrite". With Tone empty, the rewrite is "clear and natural". The rewrite can also
            be made shorter or less technical.
          </p>
          <SettingRow top>
            <strong>Learn my writing style</strong>
            <p>
              Keeps the last 10 messages you wrote in each language, on this computer. When you
              click "Rewrite", "My tone" sends the LLM chosen above the latest 3 in the language
              of your text, as examples of your voice. Turn this off to delete them.
            </p>
            <Checkbox
              slot="control"
              appearance="settings"
              checked={llm.learn_style}
              disabled={isLoading || !llm.enabled}
              on:click={() => save({ ...llm, learn_style: !llm.learn_style })}
            >
              {#if llm.learn_style}<CheckIcon className="control-icon" />{/if}
            </Checkbox>
          </SettingRow>
          {#if status}
            <p class="result-summary">{status}</p>
          {/if}
        </div>
        <div class="divider"></div>
        <Learned />
      </section>
