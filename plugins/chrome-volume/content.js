(() => {
  if (globalThis.nockVolumeListening) return;
  globalThis.nockVolumeListening = true;
  let media;
  let token;

  function currentPlayer() {
    const elements = [...document.querySelectorAll("audio, video")];
    const playing = elements.filter(element => !element.paused && !element.ended);
    if (playing.length > 1) return {ambiguous: true};
    const current = playing[0] ?? (elements.includes(media) ? media : null);
    if (!current) return null;
    if (media !== current) {
      media = current;
      token = (crypto.getRandomValues(new Uint32Array(1))[0] >>> 1) || 1;
    }
    const volumeControls = media.matches("audio.music-player-audio")
      ? media.closest(".react-jinke-music-player-main")?.querySelector(".play-sounds")
      : null;
    const fraction = volumeControls ? Math.sqrt(media.volume) : media.volume;
    return {
      volumeControls,
      level: Math.round(fraction * 1000),
      muted: media.muted || Boolean(volumeControls && media.volume === 0),
      playing: playing.length === 1,
    };
  }

  function setVolume(player, level) {
    const fraction = level / 1000;
    const slider = player.volumeControls?.querySelector(".sound-operation");
    const box = slider?.getBoundingClientRect();
    if (box?.width > 0) {
      // Use the player's slider handler so its saved level and displayed value update.
      const position = {clientX: box.left + box.width * fraction, clientY: box.top + box.height / 2};
      slider.dispatchEvent(new MouseEvent("mousedown", {...position, bubbles: true, cancelable: true, buttons: 1}));
      document.dispatchEvent(new MouseEvent("mouseup", {...position, bubbles: true}));
    }
    const expected = player.volumeControls ? fraction ** 2 : fraction;
    if (Math.abs(media.volume - expected) > 0.002 || !box?.width) media.volume = expected;
  }

  function setMute(player, muted) {
    const icon = player.volumeControls?.querySelector(".sounds-icon");
    if (!icon) {
      media.muted = muted;
    } else if (muted) {
      if (media.volume > 0) icon.click();
    } else {
      media.muted = false;
      if (media.volume === 0) icon.click();
    }
  }

  chrome.runtime.onMessage.addListener((message, sender, reply) => {
    if (sender.id !== chrome.runtime.id || message.origin !== location.origin) return;
    let player = currentPlayer();
    if (message.op === "set" && player && !player.ambiguous && message.token === token) {
      if (message.level >= 0) {
        media.muted = false;
        setVolume(player, message.level);
      }
      if (message.mute === 1 || (message.mute === 0 && message.level < 0)) {
        setMute(player, message.mute === 1);
      }
      player = currentPlayer();
    }
    if (player && !player.ambiguous) {
      reply({token, level: player.level, muted: player.muted, playing: player.playing});
    } else {
      reply(player);
    }
  });
})();
