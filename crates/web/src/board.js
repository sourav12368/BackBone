// Drag and drop for a board. Every card already has buttons that post a form; this only
// lets a card be dropped on a column and updates the page when the server accepts the move.
// The server decides every move: a refusal leaves the card where it was.
(function () {
  var board = document.querySelector('[data-board]');
  if (!board) return;
  var status = document.querySelector('[data-board-status]');
  var dragged = null;
  function say(text) {
    if (status) status.textContent = text;
  }
  board.addEventListener('dragstart', function (event) {
    var card = event.target.closest('[data-card]');
    if (!card) return;
    dragged = card;
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData('text/plain', card.getAttribute('data-card'));
  });
  board.addEventListener('dragend', function () {
    dragged = null;
  });
  board.addEventListener('dragover', function (event) {
    if (dragged && event.target.closest('[data-column]')) event.preventDefault();
  });
  board.addEventListener('drop', function (event) {
    var lane = event.target.closest('[data-column]');
    if (!lane || !dragged) return;
    event.preventDefault();
    var card = dragged;
    dragged = null;
    var to = lane.getAttribute('data-column');
    if (card.closest('[data-column]') === lane) return;
    var body = new URLSearchParams();
    body.set(board.getAttribute('data-id-field'), card.getAttribute('data-card'));
    body.set(board.getAttribute('data-column-field'), to);
    say('');
    fetch(board.getAttribute('data-post'), {
      method: 'POST',
      credentials: 'same-origin',
      headers: {
        Accept: 'application/json',
        'Content-Type': 'application/x-www-form-urlencoded',
      },
      body: body.toString(),
    })
      .then(function (response) {
        if (!response.ok) throw new Error('refused');
        return response.json();
      })
      .then(function (result) {
        var target = board.querySelector('[data-column="' + result.column + '"] [data-cards]');
        if (!target) throw new Error('unknown column');
        target.appendChild(card);
        // The buttons offer the other columns, so hide the one the card is now in.
        card.querySelectorAll('button[value]').forEach(function (button) {
          button.hidden = button.value === result.column;
        });
      })
      .catch(function () {
        say(board.getAttribute('data-error'));
      });
  });
})();
