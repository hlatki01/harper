<script lang="ts">
import { Checkbox, CheckIcon, Input, SettingRow } from 'components';
import { onMount } from 'svelte';
import { Client, type LlmConfig } from '$lib/client';

let llm: LlmConfig = { enabled: false, learn_style: false, url: '', model: '', instructions: '' };
// Text fields edit these copies; a change saves them into `llm`.
let model = '';
let url = '';
let instructions = '';
let isLoading = true;
let status = '';
onMount(async () => {
	try {
		llm = await Client.getLlmConfig();
		model = llm.model;
		url = llm.url;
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
</script>

<section>
        <div class="stanza">
          <div class="eyebrow">Fix the whole text</div>
          <p class="section-copy">
            When you stop typing a text that has mistakes, Harper shows the whole text corrected
            above it. Press Tab to accept or Esc to cancel. Harper's rules write the correction
            unless a local LLM is turned on below. With the LLM on, selecting two or more words in
            an editor also shows them corrected, with a button to rewrite them in your tone.
          </p>
          <SettingRow top>
            <strong>Use a local LLM (Ollama)</strong>
            <p>
              Sends each text that has mistakes, and each text you select in an editor, to the
              Ollama server below. Keep the server on this Mac so your text stays on it.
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
              Keeps the last 30 messages you wrote, on this computer only. When you click "Rewrite",
              "My tone" shows the LLM the ones closest to your text, in the same language, as
              examples of your voice. Turn this off to delete them.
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
      </section>
