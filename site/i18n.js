// The website's words in its five languages, from clients/rune/i18n/web/ (the same table as the app). The page follows
// navigator.languages until someone picks a language; the menu can always switch to English. Film, channel and people names
// in demo/data.js, titles.js and games.js are content, not chrome, and stay as they are.
import { controlActivatesNatively } from "./keys.js";

export const LOCALES = [
  { id: "en", tag: "en", label: "English" },
  { id: "es", tag: "es", label: "Español" },
  { id: "fr", tag: "fr", label: "Français" },
  { id: "de", tag: "de", label: "Deutsch" },
  { id: "pt-BR", tag: "pt-BR", label: "Português (Brasil)" },
];

/** The TV remote's buttons, named as their message keys, and the key each sends to the app. */
export const REMOTE_KEYS = { Up: "ArrowUp", Down: "ArrowDown", Left: "ArrowLeft", Right: "ArrowRight", OK: "Enter", Back: "Escape", Menu: "ContextMenu" };
/** The three buttons of a Mac window, in order; their names are their message keys. */
export const WINDOW_BUTTONS = ["Close", "Minimise", "Full screen"];

/** Whether a key event is the page's own rather than the taken-over app's: fields keep arrows and letters, native controls
 *  keep Enter and Space, and the browser's shortcuts and Tab are never taken. */
export function keyStaysOnPage(e) {
  return e.key === "Tab" || e.ctrlKey || e.metaKey || e.altKey || !!e.target?.closest?.("input, textarea, select") || controlActivatesNatively(e.target, e.key);
}

/** Takes keys for the taken-over app, lighting that TV's on-screen remote for every remote key the app receives, whether
 *  it came from the page or the canvas itself. Keys the page keeps and untrusted ones are left alone and light nothing.
 *  Returns a function that stops listening. */
export function installKeyCapture({
  getTaken, getPad, keys, send,
  on = (type, fn, capture) => globalThis.addEventListener?.(type, fn, capture),
  off = (type, fn, capture) => globalThis.removeEventListener?.(type, fn, capture),
}) {
  const handlers = {};
  for (const type of ["keydown", "keyup"]) {
    handlers[type] = (e) => {
      const canvas = getTaken();
      if (!canvas || !e.isTrusted || keyStaysOnPage(e)) return;
      const pad = getPad?.(canvas);
      const name = pad && Object.keys(keys).find((k) => keys[k] === e.key);
      if (name) pad.light(name, type === "keydown");
      if (e.target === canvas) return;
      e.preventDefault(); e.stopImmediatePropagation();
      send(canvas, type, e);
    };
    on(type, handlers[type], true);
  }
  return () => { for (const type of ["keydown", "keyup"]) off(type, handlers[type], true); };
}

export const MESSAGES = {
  "en": {
    "web.hero.title": "<b>zedTV,</b> the one personal media app to rule them all",
    "web.footer": "Not affiliated with Jellyfin or Stremio. Uses the TMDB API but is not endorsed or certified by TMDB. The movie playing is a piece of <a href=\"https://studio.blender.org/projects/charge/\">Charge</a> by Blender Studio, <a href=\"https://creativecommons.org/licenses/by/4.0/\">CC BY 4.0</a>. The other open films © Blender Foundation, CC BY. Scores come from ESPN, Formula 1 results from <a href=\"https://jolpi.ca/\">Jolpica</a> (<a href=\"https://creativecommons.org/licenses/by-nc-sa/4.0/\">CC BY-NC-SA 4.0</a>), circuit shapes from <a href=\"https://github.com/bacinger/f1-circuits\">f1-circuits</a> (MIT), and the race photos are <a href=\"/site/photos.html\">their photographers’</a>. Team names and badges belong to their owners. The channels here are made up. <a href=\"https://github.com/jask-aran/jaskTV\">Source code</a>",
    "web.get.note": "On a TV, enter <b>zedtv.jask-aran.com/app</b> in the Downloader app. If it won’t install, your TV needs <b>zedtv.jask-aran.com/app64</b>. Windows may warn you about a new app: choose More info, then Run anyway. Your Mac won’t open it the first time: go to System Settings, then Privacy &amp; Security, and choose Open Anyway.",
    "web.photos.intro": "From Wikimedia Commons, each used under its own licence. They’re cropped, made smaller, and darkened behind the words. The photographers have no part in zedTV. <a href=\"/\">Back to zedTV</a>",
    "web.story.real": "This is the real zedTV app,\nrunning in your browser",
    "web.story.home": "Everything you have,\nwhere you left off",
    "web.story.discover": "Discover new\nmovies and shows",
    "web.story.play": "Start watching\non your computer…",
    "web.story.tv": "…move it to\nthe big screen…",
    "web.story.remote": "…control it from\nyour phone…",
    "web.story.week": "This week’s games,\nwith live scores",
    "web.story.search": "One search finds\neverything you have",
    "web.story.game": "Open any game for player\nstats and the standings",
    "web.story.season": "Every league’s season,\nside by side",
    "web.story.reminder": "A game you asked about starts.\nOne tap and you’re there",
    "web.story.typePhone": "Or type on your phone,\nand find it on your TV",
    "web.story.races": "Open one to see\nevery race",
    "web.story.gameChannels": "Later, what’s on now\non your channels",
    "web.story.phoneSearch": "One search for movies,\nshows, channels and games",
    "web.story.phoneCopies": "Every copy you have,\nthe best one first",
    "web.story.phoneSend": "Send it\nto your TV…",
    "web.story.phonePlay": "Press play\non your computer…",
    "web.story.phoneTv": "…watch it there…",
    "web.story.phoneTvTogether": "…keep going\non your TV…",
    "web.story.phoneAlong": "…and take it\nwith you",
    "web.story.phoneGame": "Later, a game, and your\nchannels that show it",
    "zedTV, the one personal media app to rule them all": "zedTV, the one personal media app to rule them all",
    "One app for your movies, shows and live TV, on your computer, TV and phone.": "One app for your movies, shows and live TV, on your computer, TV and phone.",
    "Log in": "Log in",
    "Download": "Download",
    "Sign up": "Sign up",
    "Runs on": "Runs on",
    "Coming soon": "Coming soon",
    "Pause": "Pause",
    "Play": "Play",
    "Parts of the story": "Parts of the story",
    "The real app, on a computer": "The real app, on a computer",
    "The real app, on a TV": "The real app, on a TV",
    "The real app, on a phone": "The real app, on a phone",
    "Try it yourself": "Try it yourself",
    "Give it back": "Give it back",
    "Use the remote, or your arrow keys, Enter and Esc": "Use the remote, or your arrow keys, Enter and Esc",
    "All your movies, shows and channels, in one library.": "All your movies, shows and channels, in one library.",
    "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.": "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.",
    "Know what’s on, and where to watch it.": "Know what’s on, and where to watch it.",
    "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.": "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.",
    "Your teams": "Your teams",
    "Follow the teams you care about, and their games come to the top.": "Follow the teams you care about, and their games come to the top.",
    "Reminders": "Reminders",
    "Set one for a game or a whole team. It tells you while zedTV is open.": "Set one for a game or a whole team. It tells you while zedTV is open.",
    "Every copy, best first.": "Every copy, best first.",
    "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.": "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.",
    "Carry on from the same minute.": "Carry on from the same minute.",
    "Stop on the TV and pick it up on your phone.": "Stop on the TV and pick it up on your phone.",
    "What’s on, right now.": "What’s on, right now.",
    "Every channel you have, with what’s next. Your own come first, and the rest are a search away.": "Every channel you have, with what’s next. Your own come first, and the rest are a search away.",
    "Made for a remote": "Made for a remote",
    "Every page works with four arrows and OK.": "Every page works with four arrows and OK.",
    "Skip intros": "Skip intros",
    "Straight to the episode, and past the credits.": "Straight to the episode, and past the credits.",
    "Downloads": "Downloads",
    "Save a movie or a season to your library.": "Save a movie or a season to your library.",
    "Subtitles": "Subtitles",
    "Pick the track that suits you.": "Pick the track that suits you.",
    "Sleep timer": "Sleep timer",
    "Stops by itself when you have drifted off.": "Stops by itself when you have drifted off.",
    "Picture in picture": "Picture in picture",
    "Keep watching while you do something else.": "Keep watching while you do something else.",
    "Family PIN": "Family PIN",
    "Keep some channels out of sight.": "Keep some channels out of sight.",
    "No server needed": "No server needed",
    "The app does it all. Add a home server if you want one.": "The app does it all. Add a home server if you want one.",
    "Now you.": "Now you.",
    "This is the app itself, with a few movies to play with.": "This is the app itself, with a few movies to play with.",
    "Try the app": "Try the app",
    "Get zedTV": "Get zedTV",
    "Phones and tablets": "Phones and tablets",
    "Sticks, cubes and TVs": "Sticks, cubes and TVs",
    "And Android TV": "And Android TV",
    "Unzip it and open zedTV": "Unzip it and open zedTV",
    "Apple silicon, macOS 15": "Apple silicon, macOS 15",
    "Allow it to run, then open it": "Allow it to run, then open it",
    "Older phones (32-bit)": "Older phones (32-bit)",
    "If it won’t install (64-bit)": "If it won’t install (64-bit)",
    "Source on GitHub": "Source on GitHub",
    "zedTV comes with no movies or channels of its own.": "zedTV comes with no movies or channels of its own.",
    "Race photos on the zedTV website": "Race photos on the zedTV website",
    "Race photos": "Race photos",
    "by": "by",
    "Language": "Language",
    "Browser language": "Browser language",
    "English": "English",
    "Español (Beta)": "Español (Beta)",
    "Français (Beta)": "Français (Beta)",
    "Deutsch (Beta)": "Deutsch (Beta)",
    "Português (Brasil) (Beta)": "Português (Brasil) (Beta)",
    "The app couldn’t start in this browser.": "The app couldn’t start in this browser.",
    "Remote": "Remote",
    "Up": "Up",
    "Down": "Down",
    "Left": "Left",
    "Right": "Right",
    "OK": "OK",
    "Back": "Back",
    "Menu": "Menu",
    "Close": "Close",
    "Minimise": "Minimise",
    "Full screen": "Full screen",
    "Starting now": "Starting now",
    "Starting…": "Starting…",
    "It didn’t start. Try again": "It didn’t start. Try again"
  },
  "es": {
    "web.hero.title": "<b>zedTV,</b> la única app personal de medios para gobernarlos a todos",
    "web.footer": "No está afiliado a Jellyfin ni a Stremio. Usa la API de TMDB, pero no está avalado ni certificado por TMDB. La película que se reproduce es un fragmento de <a href=\"https://studio.blender.org/projects/charge/\">Charge</a> de Blender Studio, <a href=\"https://creativecommons.org/licenses/by/4.0/\">CC BY 4.0</a>. Las demás películas abiertas © Blender Foundation, CC BY. Las puntuaciones vienen de ESPN, los resultados de Fórmula 1 de <a href=\"https://jolpi.ca/\">Jolpica</a> (<a href=\"https://creativecommons.org/licenses/by-nc-sa/4.0/\">CC BY-NC-SA 4.0</a>), las formas de los circuitos de <a href=\"https://github.com/bacinger/f1-circuits\">f1-circuits</a> (MIT) y las fotos de carrera son de <a href=\"/site/photos.html\">sus fotógrafos</a>. Los nombres de equipos e insignias pertenecen a sus dueños. Los canales de aquí son inventados. <a href=\"https://github.com/jask-aran/jaskTV\">Código fuente</a>",
    "web.get.note": "En una tele, escribe <b>zedtv.jask-aran.com/app</b> en la app Downloader. Si no se instala, tu tele necesita <b>zedtv.jask-aran.com/app64</b>. Windows puede avisarte de que es una app nueva: elige Más información y luego Ejecutar de todas formas. Tu Mac no lo abrirá la primera vez: ve a Ajustes del Sistema, luego Privacidad &amp; seguridad, y elige Abrir de todas formas.",
    "web.photos.intro": "De Wikimedia Commons, cada una con su propia licencia. Están recortadas, reducidas y oscurecidas tras las palabras. Sus fotógrafos no tienen relación con zedTV. <a href=\"/\">Volver a zedTV</a>",
    "web.story.real": "Esta es la app real de zedTV,\nfuncionando en tu navegador",
    "web.story.home": "Todo lo que tienes,\ndonde lo dejaste",
    "web.story.discover": "Descubre nuevas\npelículas y series",
    "web.story.play": "Empieza a verla\nen tu ordenador…",
    "web.story.tv": "…pásala a\nla pantalla grande…",
    "web.story.remote": "…contrólala desde\ntu móvil…",
    "web.story.week": "Los partidos de esta semana,\ncon marcadores en directo",
    "web.story.search": "Una sola búsqueda encuentra\ntodo lo que tienes",
    "web.story.game": "Abre cualquier partido para ver\nestadísticas y la clasificación",
    "web.story.season": "La temporada de cada liga,\nlado a lado",
    "web.story.reminder": "Empieza un partido que pediste.\nUn toque y estás dentro",
    "web.story.typePhone": "O escribe en tu móvil\ny búscalo en tu tele",
    "web.story.races": "Abre una para ver\ntodas las carreras",
    "web.story.gameChannels": "Luego, lo que echan ahora\nen tus canales",
    "web.story.phoneSearch": "Una búsqueda de películas,\nseries, canales y partidos",
    "web.story.phoneCopies": "Cada copia que tienes,\nla mejor primero",
    "web.story.phoneSend": "Envíala\na tu tele…",
    "web.story.phonePlay": "Pulsa play\nen tu ordenador…",
    "web.story.phoneTv": "…mírala allí…",
    "web.story.phoneTvTogether": "…sigue en\ntu tele…",
    "web.story.phoneAlong": "…y llévatela\ncontigo",
    "web.story.phoneGame": "Luego, un partido y tus\ncanales que lo emiten",
    "zedTV, the one personal media app to rule them all": "zedTV, la única app personal de medios para gobernarlos a todos",
    "One app for your movies, shows and live TV, on your computer, TV and phone.": "Una app para tus películas, series y televisión en directo, en tu ordenador, tele y móvil.",
    "Log in": "Iniciar sesión",
    "Download": "Descargar",
    "Sign up": "Crear cuenta",
    "Runs on": "Funciona en",
    "Coming soon": "Próximamente",
    "Pause": "Pausa",
    "Play": "Reproducir",
    "Parts of the story": "Partes de la historia",
    "The real app, on a computer": "La app real, en un ordenador",
    "The real app, on a TV": "La app real, en una tele",
    "The real app, on a phone": "La app real, en un móvil",
    "Try it yourself": "Pruébalo",
    "Give it back": "Devolverlo",
    "Use the remote, or your arrow keys, Enter and Esc": "Usa el mando o las flechas, Intro y Esc",
    "All your movies, shows and channels, in one library.": "Todas tus películas, series y canales, en una sola biblioteca.",
    "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.": "zedTV reúne tus listas, tus complementos de Stremio y tu servidor Jellyfin. Una búsqueda encuentra cualquier película o serie, esté donde esté.",
    "Know what’s on, and where to watch it.": "Sabe qué echan y dónde verlo.",
    "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.": "Deporte en directo y televisión en directo, en la misma app que todo lo demás. Primero los partidos y luego los canales que los emiten.",
    "Your teams": "Tus equipos",
    "Follow the teams you care about, and their games come to the top.": "Sigue a los equipos que te importan y sus partidos aparecerán arriba.",
    "Reminders": "Recordatorios",
    "Set one for a game or a whole team. It tells you while zedTV is open.": "Pon uno para un partido o para un equipo entero. Te avisa mientras zedTV está abierto.",
    "Every copy, best first.": "Cada copia, la mejor primero.",
    "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.": "Ver ahora elige la mejor que encuentra. Abre Fuentes para escoger la tuya o guarda una copia en tu servidor para la próxima vez.",
    "Carry on from the same minute.": "Continúa desde el mismo minuto.",
    "Stop on the TV and pick it up on your phone.": "Páralo en la tele y recógelo en tu móvil.",
    "What’s on, right now.": "Qué echan ahora mismo.",
    "Every channel you have, with what’s next. Your own come first, and the rest are a search away.": "Todos los canales que tienes, con lo que viene después. Los tuyos van primero y el resto está a una búsqueda.",
    "Made for a remote": "Pensada para el mando",
    "Every page works with four arrows and OK.": "Todas las páginas funcionan con cuatro flechas y OK.",
    "Skip intros": "Saltar intros",
    "Straight to the episode, and past the credits.": "Directo al episodio y más allá de los créditos.",
    "Downloads": "Descargas",
    "Save a movie or a season to your library.": "Guarda una película o una temporada en tu biblioteca.",
    "Subtitles": "Subtítulos",
    "Pick the track that suits you.": "Elige la pista que mejor te vaya.",
    "Sleep timer": "Temporizador de apagado",
    "Stops by itself when you have drifted off.": "Se apaga solo cuando te has dormido.",
    "Picture in picture": "Imagen en imagen",
    "Keep watching while you do something else.": "Sigue viendo mientras haces otra cosa.",
    "Family PIN": "PIN familiar",
    "Keep some channels out of sight.": "Mantén algunos canales fuera de la vista.",
    "No server needed": "Sin servidor",
    "The app does it all. Add a home server if you want one.": "La app lo hace todo. Añade un servidor en casa si quieres.",
    "Now you.": "Ahora te toca.",
    "This is the app itself, with a few movies to play with.": "Esta es la propia app, con unas cuantas películas para probar.",
    "Try the app": "Prueba la app",
    "Get zedTV": "Obtén zedTV",
    "Phones and tablets": "Móviles y tabletas",
    "Sticks, cubes and TVs": "Sticks, cubos y teles",
    "And Android TV": "Y Android TV",
    "Unzip it and open zedTV": "Descomprímelo y abre zedTV",
    "Apple silicon, macOS 15": "Apple silicon, macOS 15",
    "Allow it to run, then open it": "Permite que se ejecute y luego ábrelo",
    "Older phones (32-bit)": "Móviles antiguos (32 bits)",
    "If it won’t install (64-bit)": "Si no se instala (64 bits)",
    "Source on GitHub": "Código en GitHub",
    "zedTV comes with no movies or channels of its own.": "zedTV no trae películas ni canales propios.",
    "Race photos on the zedTV website": "Fotos de carreras en la web de zedTV",
    "Race photos": "Fotos de carreras",
    "by": "por",
    "Language": "Idioma",
    "Browser language": "Idioma del navegador",
    "English": "English",
    "Español (Beta)": "Español (Beta)",
    "Français (Beta)": "Français (Beta)",
    "Deutsch (Beta)": "Deutsch (Beta)",
    "Português (Brasil) (Beta)": "Português (Brasil) (Beta)",
    "The app couldn’t start in this browser.": "La app no pudo iniciarse en este navegador.",
    "Remote": "Mando",
    "Up": "Arriba",
    "Down": "Abajo",
    "Left": "Izquierda",
    "Right": "Derecha",
    "OK": "Aceptar",
    "Back": "Atrás",
    "Menu": "Menú",
    "Close": "Cerrar",
    "Minimise": "Minimizar",
    "Full screen": "Pantalla completa",
    "Starting now": "Empieza ahora",
    "Starting…": "Iniciando…",
    "It didn’t start. Try again": "No inició. Inténtalo de nuevo."
  },
  "fr": {
    "web.hero.title": "<b>zedTV,</b> l’unique appli personnelle de médias pour les gouverner tous",
    "web.footer": "Non affilié à Jellyfin ni à Stremio. Utilise l’API TMDB mais n’est ni approuvé ni certifié par TMDB. Le film qui passe est un extrait de <a href=\"https://studio.blender.org/projects/charge/\">Charge</a> de Blender Studio, sous <a href=\"https://creativecommons.org/licenses/by/4.0/\">CC BY 4.0</a>. Les autres films ouverts © Blender Foundation, CC BY. Les scores viennent d’ESPN, les résultats de Formule 1 de <a href=\"https://jolpi.ca/\">Jolpica</a> (<a href=\"https://creativecommons.org/licenses/by-nc-sa/4.0/\">CC BY-NC-SA 4.0</a>), les tracés de circuits de <a href=\"https://github.com/bacinger/f1-circuits\">f1-circuits</a> (MIT), et les photos de course sont de <a href=\"/site/photos.html\">leurs photographes</a>. Les noms d’équipes et les écussons appartiennent à leurs propriétaires. Les chaînes ici sont inventées. <a href=\"https://github.com/jask-aran/jaskTV\">Code source</a>",
    "web.get.note": "Sur une TV, saisissez <b>zedtv.jask-aran.com/app</b> dans l’appli Downloader. S’il ne s’installe pas, votre TV a besoin de <b>zedtv.jask-aran.com/app64</b>. Windows peut vous avertir qu’il s’agit d’une nouvelle appli : choisissez Plus d’infos, puis Exécuter quand même. Votre Mac ne l’ouvrira pas la première fois : allez dans Réglages Système, puis Confidentialité &amp; sécurité, et choisissez Ouvrir quand même.",
    "web.photos.intro": "De Wikimedia Commons, chacune sous sa propre licence. Elles sont recadrées, réduites et assombries derrière les mots. Les photographes n’ont aucun lien avec zedTV. <a href=\"/\">Retour à zedTV</a>",
    "web.story.real": "Voici la vraie appli zedTV,\nqui tourne dans votre navigateur",
    "web.story.home": "Tout ce que vous avez,\nlà où vous en étiez",
    "web.story.discover": "Découvrez de nouveaux\nfilms et séries",
    "web.story.play": "Commencez à regarder\nsur votre ordinateur…",
    "web.story.tv": "…passez-la sur\ngrand écran…",
    "web.story.remote": "…pilotez-la depuis\nvotre téléphone…",
    "web.story.week": "Les matchs de la semaine,\navec les scores en direct",
    "web.story.search": "Une seule recherche trouve\ntout ce que vous avez",
    "web.story.game": "Ouvrez un match pour les stats\ndes joueurs et le classement",
    "web.story.season": "La saison de chaque ligue,\ncôte à côte",
    "web.story.reminder": "Un match que vous avez demandé commence.\nUn appui et vous y êtes",
    "web.story.typePhone": "Ou tapez sur votre téléphone,\net trouvez-le sur votre TV",
    "web.story.races": "Ouvrez-en une pour voir\ntoutes les courses",
    "web.story.gameChannels": "Plus tard, ce qui passe maintenant\nsur vos chaînes",
    "web.story.phoneSearch": "Une recherche pour films,\nséries, chaînes et matchs",
    "web.story.phoneCopies": "Toutes vos copies,\nla meilleure d’abord",
    "web.story.phoneSend": "Envoyez-le\nsur votre TV…",
    "web.story.phonePlay": "Lancez la lecture\nsur votre ordinateur…",
    "web.story.phoneTv": "…regardez-la là-bas…",
    "web.story.phoneTvTogether": "…continuez\nsur votre TV…",
    "web.story.phoneAlong": "…et emportez-la\navec vous",
    "web.story.phoneGame": "Plus tard, un match et vos\nchaînes qui le diffusent",
    "zedTV, the one personal media app to rule them all": "zedTV, l’unique appli personnelle de médias pour les gouverner tous",
    "One app for your movies, shows and live TV, on your computer, TV and phone.": "Une appli pour vos films, séries et la TV en direct, sur votre ordinateur, votre TV et votre téléphone.",
    "Log in": "Se connecter",
    "Download": "Télécharger",
    "Sign up": "S’inscrire",
    "Runs on": "Fonctionne sur",
    "Coming soon": "Bientôt disponible",
    "Pause": "Pause",
    "Play": "Lire",
    "Parts of the story": "Étapes de l’histoire",
    "The real app, on a computer": "La vraie appli, sur un ordinateur",
    "The real app, on a TV": "La vraie appli, sur une TV",
    "The real app, on a phone": "La vraie appli, sur un téléphone",
    "Try it yourself": "Essayer",
    "Give it back": "Rendre",
    "Use the remote, or your arrow keys, Enter and Esc": "Utilisez la télécommande, ou les flèches, Entrée et Échap",
    "All your movies, shows and channels, in one library.": "Tous vos films, séries et chaînes, dans une seule bibliothèque.",
    "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.": "zedTV rassemble vos listes, vos modules complémentaires Stremio et votre serveur Jellyfin. Une recherche trouve n’importe quel film ou série, où qu’il soit.",
    "Know what’s on, and where to watch it.": "Sachez ce qui passe, et où le regarder.",
    "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.": "Sport en direct et TV en direct, dans la même appli que tout le reste. Les matchs d’abord, puis les chaînes qui les diffusent.",
    "Your teams": "Vos équipes",
    "Follow the teams you care about, and their games come to the top.": "Suivez les équipes qui vous tiennent à cœur, et leurs matchs remontent en tête.",
    "Reminders": "Rappels",
    "Set one for a game or a whole team. It tells you while zedTV is open.": "Programmez-en un pour un match ou toute une équipe. Il vous prévient pendant que zedTV est ouvert.",
    "Every copy, best first.": "Chaque copie, la meilleure d’abord.",
    "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.": "Regarder maintenant prend la meilleure qu’il trouve. Ouvrez Sources pour choisir la vôtre, ou gardez une copie sur votre serveur pour la prochaine fois.",
    "Carry on from the same minute.": "Reprenez à la même minute.",
    "Stop on the TV and pick it up on your phone.": "Arrêtez sur la TV et reprenez sur votre téléphone.",
    "What’s on, right now.": "Ce qui passe, en ce moment.",
    "Every channel you have, with what’s next. Your own come first, and the rest are a search away.": "Toutes vos chaînes, avec ce qui suit. Les vôtres d’abord, le reste à une recherche près.",
    "Made for a remote": "Pensée pour la télécommande",
    "Every page works with four arrows and OK.": "Chaque page marche avec quatre flèches et OK.",
    "Skip intros": "Passer les intros",
    "Straight to the episode, and past the credits.": "Directement à l’épisode, et au-delà du générique.",
    "Downloads": "Téléchargements",
    "Save a movie or a season to your library.": "Enregistrez un film ou une saison dans votre bibliothèque.",
    "Subtitles": "Sous-titres",
    "Pick the track that suits you.": "Choisissez la piste qui vous convient.",
    "Sleep timer": "Minuteur de veille",
    "Stops by itself when you have drifted off.": "S’arrête tout seul quand vous vous êtes endormi.",
    "Picture in picture": "Image dans l’image",
    "Keep watching while you do something else.": "Continuez à regarder pendant que vous faites autre chose.",
    "Family PIN": "Code parental",
    "Keep some channels out of sight.": "Gardez certaines chaînes hors de vue.",
    "No server needed": "Aucun serveur nécessaire",
    "The app does it all. Add a home server if you want one.": "L’appli fait tout. Ajoutez un serveur à la maison si vous en voulez un.",
    "Now you.": "À vous maintenant.",
    "This is the app itself, with a few movies to play with.": "Voici l’appli elle-même, avec quelques films pour jouer.",
    "Try the app": "Essayer l’appli",
    "Get zedTV": "Obtenez zedTV",
    "Phones and tablets": "Téléphones et tablettes",
    "Sticks, cubes and TVs": "Clés, cubes et TV",
    "And Android TV": "Et Android TV",
    "Unzip it and open zedTV": "Décompressez-le et ouvrez zedTV",
    "Apple silicon, macOS 15": "Apple silicon, macOS 15",
    "Allow it to run, then open it": "Autorisez son exécution, puis ouvrez-le",
    "Older phones (32-bit)": "Téléphones plus anciens (32 bits)",
    "If it won’t install (64-bit)": "S’il ne s’installe pas (64 bits)",
    "Source on GitHub": "Code source sur GitHub",
    "zedTV comes with no movies or channels of its own.": "zedTV ne contient ni films ni chaînes.",
    "Race photos on the zedTV website": "Photos de courses sur le site zedTV",
    "Race photos": "Photos de courses",
    "by": "par",
    "Language": "Langue",
    "Browser language": "Langue du navigateur",
    "English": "English",
    "Español (Beta)": "Español (Bêta)",
    "Français (Beta)": "Français (Bêta)",
    "Deutsch (Beta)": "Deutsch (Bêta)",
    "Português (Brasil) (Beta)": "Português (Brasil) (Bêta)",
    "The app couldn’t start in this browser.": "L’appli n’a pas pu démarrer dans ce navigateur.",
    "Remote": "Télécommande",
    "Up": "Haut",
    "Down": "Bas",
    "Left": "Gauche",
    "Right": "Droite",
    "OK": "OK",
    "Back": "Retour",
    "Menu": "Menu",
    "Close": "Fermer",
    "Minimise": "Réduire",
    "Full screen": "Plein écran",
    "Starting now": "Ça commence",
    "Starting…": "Démarrage…",
    "It didn’t start. Try again": "Démarrage impossible. Réessayez."
  },
  "de": {
    "web.hero.title": "<b>zedTV,</b> die eine persönliche Medien-App, die sie alle beherrscht",
    "web.footer": "Nicht mit Jellyfin oder Stremio verbunden. Nutzt die TMDB-API, ist aber nicht von TMDB unterstützt oder zertifiziert. Der laufende Film ist ein Ausschnitt aus <a href=\"https://studio.blender.org/projects/charge/\">Charge</a> von Blender Studio, <a href=\"https://creativecommons.org/licenses/by/4.0/\">CC BY 4.0</a>. Die anderen offenen Filme © Blender Foundation, CC BY. Ergebnisse stammen von ESPN, Formel-1-Resultate von <a href=\"https://jolpi.ca/\">Jolpica</a> (<a href=\"https://creativecommons.org/licenses/by-nc-sa/4.0/\">CC BY-NC-SA 4.0</a>), Streckenprofile von <a href=\"https://github.com/bacinger/f1-circuits\">f1-circuits</a> (MIT), und die Rennfotos sind von <a href=\"/site/photos.html\">ihren Fotograf:innen</a>. Teamnamen und Logos gehören ihren Eigentümern. Die Sender hier sind erfunden. <a href=\"https://github.com/jask-aran/jaskTV\">Quellcode</a>",
    "web.get.note": "Gib auf einem TV <b>zedtv.jask-aran.com/app</b> in der Downloader-App ein. Falls es sich nicht installieren lässt, braucht dein TV <b>zedtv.jask-aran.com/app64</b>. Windows warnt dich vielleicht vor einer neuen App: Wähle Weitere Informationen und dann Trotzdem ausführen. Dein Mac öffnet sie beim ersten Mal nicht: Gehe zu Systemeinstellungen, dann Datenschutz &amp; Sicherheit, und wähle Trotzdem öffnen.",
    "web.photos.intro": "Von Wikimedia Commons, jeweils unter eigener Lizenz. Sie sind zugeschnitten, verkleinert und hinter den Text abgedunkelt. Die Fotograf:innen haben nichts mit zedTV zu tun. <a href=\"/\">Zurück zu zedTV</a>",
    "web.story.real": "Das ist die echte zedTV-App,\ndie in deinem Browser läuft",
    "web.story.home": "Alles, was du hast,\ndort, wo du aufgehört hast",
    "web.story.discover": "Neue Filme und Serien\nentdecken",
    "web.story.play": "Auf deinem Computer\nanschauen…",
    "web.story.tv": "…auf den großen\nBildschirm holen…",
    "web.story.remote": "…vom Handy aus\nsteuern…",
    "web.story.week": "Die Spiele dieser Woche,\nmit Live-Ergebnissen",
    "web.story.search": "Eine Suche findet\nalles, was du hast",
    "web.story.game": "Jedes Spiel öffnen für Spieler-\nstatistiken und die Tabelle",
    "web.story.season": "Die Saison jeder Liga,\nSeite an Seite",
    "web.story.reminder": "Ein Spiel, das du wolltest, beginnt.\nEin Tipp und du bist dabei",
    "web.story.typePhone": "Oder tippe am Handy\nund finde es auf deinem TV",
    "web.story.races": "Eine öffnen, um\njedes Rennen zu sehen",
    "web.story.gameChannels": "Später: was jetzt\nauf deinen Sendern läuft",
    "web.story.phoneSearch": "Eine Suche nach Filmen,\nSerien, Sendern und Spielen",
    "web.story.phoneCopies": "Jede Kopie, die du hast,\ndie beste zuerst",
    "web.story.phoneSend": "Auf deinen TV\nsenden…",
    "web.story.phonePlay": "Am Computer\nauf Wiedergabe drücken…",
    "web.story.phoneTv": "…dort anschauen…",
    "web.story.phoneTvTogether": "…auf deinem TV\nweiterschauen…",
    "web.story.phoneAlong": "…und nimm sie\nmit",
    "web.story.phoneGame": "Später ein Spiel und deine\nSender, die es zeigen",
    "zedTV, the one personal media app to rule them all": "zedTV, die eine persönliche Medien-App, die sie alle beherrscht",
    "One app for your movies, shows and live TV, on your computer, TV and phone.": "Eine App für deine Filme, Serien und Live-TV – auf Computer, TV und Handy.",
    "Log in": "Anmelden",
    "Download": "Herunterladen",
    "Sign up": "Registrieren",
    "Runs on": "Läuft auf",
    "Coming soon": "Demnächst",
    "Pause": "Pause",
    "Play": "Abspielen",
    "Parts of the story": "Teile der Geschichte",
    "The real app, on a computer": "Die echte App, auf einem Computer",
    "The real app, on a TV": "Die echte App, auf einem TV",
    "The real app, on a phone": "Die echte App, auf einem Handy",
    "Try it yourself": "Ausprobieren",
    "Give it back": "Zurückgeben",
    "Use the remote, or your arrow keys, Enter and Esc": "Nutze die Fernbedienung oder die Pfeiltasten, Eingabe und Esc",
    "All your movies, shows and channels, in one library.": "Alle deine Filme, Serien und Sender in einer Bibliothek.",
    "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.": "zedTV bündelt deine Playlists, deine Stremio-Add-ons und deinen Jellyfin-Server. Eine Suche findet jeden Film und jede Serie, egal wo sie liegen.",
    "Know what’s on, and where to watch it.": "Weiß, was läuft, und wo du es schauen kannst.",
    "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.": "Live-Sport und Live-TV in derselben App wie alles andere. Erst die Spiele, dann die Sender, die sie zeigen.",
    "Your teams": "Deine Teams",
    "Follow the teams you care about, and their games come to the top.": "Folge den Teams, die dir wichtig sind, und ihre Spiele rücken nach oben.",
    "Reminders": "Erinnerungen",
    "Set one for a game or a whole team. It tells you while zedTV is open.": "Leg eine für ein Spiel oder ein ganzes Team an. Sie meldet sich, solange zedTV geöffnet ist.",
    "Every copy, best first.": "Jede Kopie, die beste zuerst.",
    "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.": "Jetzt ansehen nimmt die beste, die es findet. Öffne Quellen, um deine eigene zu wählen, oder behalte eine Kopie auf deinem Server für das nächste Mal.",
    "Carry on from the same minute.": "Mach an derselben Minute weiter.",
    "Stop on the TV and pick it up on your phone.": "Halt auf dem TV an und mach auf dem Handy weiter.",
    "What’s on, right now.": "Was gerade läuft.",
    "Every channel you have, with what’s next. Your own come first, and the rest are a search away.": "Alle Sender, die du hast, mit dem, was als Nächstes kommt. Deine eigenen zuerst, der Rest ist nur eine Suche entfernt.",
    "Made for a remote": "Für die Fernbedienung gemacht",
    "Every page works with four arrows and OK.": "Jede Seite funktioniert mit vier Pfeiltasten und OK.",
    "Skip intros": "Intros überspringen",
    "Straight to the episode, and past the credits.": "Direkt zur Folge und über den Abspann hinaus.",
    "Downloads": "Downloads",
    "Save a movie or a season to your library.": "Speichere einen Film oder eine Staffel in deiner Bibliothek.",
    "Subtitles": "Untertitel",
    "Pick the track that suits you.": "Wähle die Spur, die zu dir passt.",
    "Sleep timer": "Sleep-Timer",
    "Stops by itself when you have drifted off.": "Stoppt von selbst, wenn du eingeschlafen bist.",
    "Picture in picture": "Bild im Bild",
    "Keep watching while you do something else.": "Weiterschauen, während du etwas anderes machst.",
    "Family PIN": "Familien-PIN",
    "Keep some channels out of sight.": "Halte einige Sender außer Sichtweite.",
    "No server needed": "Kein Server nötig",
    "The app does it all. Add a home server if you want one.": "Die App kann alles. Füge einen Heimserver hinzu, wenn du möchtest.",
    "Now you.": "Jetzt du.",
    "This is the app itself, with a few movies to play with.": "Das ist die App selbst, mit ein paar Filmen zum Ausprobieren.",
    "Try the app": "App ausprobieren",
    "Get zedTV": "Hol dir zedTV",
    "Phones and tablets": "Handys und Tablets",
    "Sticks, cubes and TVs": "Sticks, Cubes und TVs",
    "And Android TV": "Und Android TV",
    "Unzip it and open zedTV": "Entpacken und zedTV öffnen",
    "Apple silicon, macOS 15": "Apple Silicon, macOS 15",
    "Allow it to run, then open it": "Ausführen erlauben und dann öffnen",
    "Older phones (32-bit)": "Ältere Handys (32-bit)",
    "If it won’t install (64-bit)": "Falls es nicht installiert (64-bit)",
    "Source on GitHub": "Quellcode auf GitHub",
    "zedTV comes with no movies or channels of its own.": "zedTV enthält keine eigenen Filme oder Sender.",
    "Race photos on the zedTV website": "Rennfotos auf der zedTV-Website",
    "Race photos": "Rennfotos",
    "by": "von",
    "Language": "Sprache",
    "Browser language": "Browsersprache",
    "English": "English",
    "Español (Beta)": "Español (Beta)",
    "Français (Beta)": "Français (Beta)",
    "Deutsch (Beta)": "Deutsch (Beta)",
    "Português (Brasil) (Beta)": "Português (Brasil) (Beta)",
    "The app couldn’t start in this browser.": "Die App konnte in diesem Browser nicht starten.",
    "Remote": "Fernbedienung",
    "Up": "Oben",
    "Down": "Unten",
    "Left": "Links",
    "Right": "Rechts",
    "OK": "OK",
    "Back": "Zurück",
    "Menu": "Menü",
    "Close": "Schließen",
    "Minimise": "Minimieren",
    "Full screen": "Vollbild",
    "Starting now": "Beginnt jetzt",
    "Starting…": "Startet…",
    "It didn’t start. Try again": "Start fehlgeschlagen. Nochmal versuchen."
  },
  "pt-BR": {
    "web.hero.title": "<b>zedTV,</b> o único app pessoal de mídia para dominá-los todos",
    "web.footer": "Não é afiliado ao Jellyfin nem ao Stremio. Usa a API do TMDB, mas não é endossado nem certificado pelo TMDB. O filme em exibição é um trecho de <a href=\"https://studio.blender.org/projects/charge/\">Charge</a>, da Blender Studio, <a href=\"https://creativecommons.org/licenses/by/4.0/\">CC BY 4.0</a>. Os outros filmes abertos © Blender Foundation, CC BY. Placar vem da ESPN, resultados da Fórmula 1 vêm do <a href=\"https://jolpi.ca/\">Jolpica</a> (<a href=\"https://creativecommons.org/licenses/by-nc-sa/4.0/\">CC BY-NC-SA 4.0</a>), desenhos de circuitos do <a href=\"https://github.com/bacinger/f1-circuits\">f1-circuits</a> (MIT), e as fotos das corridas são <a href=\"/site/photos.html\">dos fotógrafos</a>. Nomes de times e escudos pertencem aos seus donos. Os canais daqui são inventados. <a href=\"https://github.com/jask-aran/jaskTV\">Código-fonte</a>",
    "web.get.note": "Numa TV, digite <b>zedtv.jask-aran.com/app</b> no app Downloader. Se não instalar, sua TV precisa de <b>zedtv.jask-aran.com/app64</b>. O Windows pode avisar sobre um app novo: escolha Mais informações e depois Executar mesmo assim. Seu Mac não vai abrir na primeira vez: vá em Ajustes do Sistema, depois Privacidade &amp; Segurança, e escolha Abrir mesmo assim.",
    "web.photos.intro": "Do Wikimedia Commons, cada uma sob sua própria licença. Elas são recortadas, reduzidas e escurecidas atrás das palavras. Os fotógrafos não têm relação com o zedTV. <a href=\"/\">Voltar ao zedTV</a>",
    "web.story.real": "Este é o app de verdade da zedTV,\nrodando no seu navegador",
    "web.story.home": "Tudo o que você tem,\nde onde parou",
    "web.story.discover": "Descubra novos\nfilmes e séries",
    "web.story.play": "Comece a assistir\nno seu computador…",
    "web.story.tv": "…passe para\na tela grande…",
    "web.story.remote": "…controle pelo\nseu celular…",
    "web.story.week": "Os jogos desta semana,\ncom placares ao vivo",
    "web.story.search": "Uma busca encontra\ntudo o que você tem",
    "web.story.game": "Abra qualquer jogo para ver\nestatísticas e a classificação",
    "web.story.season": "A temporada de cada liga,\nlado a lado",
    "web.story.reminder": "Um jogo que você pediu vai começar.\nUm toque e você está lá",
    "web.story.typePhone": "Ou digite no celular\ne encontre na sua TV",
    "web.story.races": "Abra uma para ver\ntodas as corridas",
    "web.story.gameChannels": "Depois, o que está passando\nnos seus canais",
    "web.story.phoneSearch": "Uma busca por filmes,\nséries, canais e jogos",
    "web.story.phoneCopies": "Cada cópia que você tem,\na melhor primeiro",
    "web.story.phoneSend": "Envie para\na sua TV…",
    "web.story.phonePlay": "Aperte play\nno seu computador…",
    "web.story.phoneTv": "…assista lá…",
    "web.story.phoneTvTogether": "…continue\nna sua TV…",
    "web.story.phoneAlong": "…e leve\ncom você",
    "web.story.phoneGame": "Depois, um jogo e seus\ncanais que o transmitem",
    "zedTV, the one personal media app to rule them all": "zedTV, o único app pessoal de mídia para dominá-los todos",
    "One app for your movies, shows and live TV, on your computer, TV and phone.": "Um app para seus filmes, séries e TV ao vivo, no computador, na TV e no celular.",
    "Log in": "Entrar",
    "Download": "Baixar",
    "Sign up": "Criar conta",
    "Runs on": "Roda em",
    "Coming soon": "Em breve",
    "Pause": "Pausar",
    "Play": "Reproduzir",
    "Parts of the story": "Partes da história",
    "The real app, on a computer": "O app de verdade, no computador",
    "The real app, on a TV": "O app de verdade, na TV",
    "The real app, on a phone": "O app de verdade, no celular",
    "Try it yourself": "Experimente",
    "Give it back": "Devolver",
    "Use the remote, or your arrow keys, Enter and Esc": "Use o controle, ou as setas, Enter e Esc",
    "All your movies, shows and channels, in one library.": "Todos os seus filmes, séries e canais, numa única biblioteca.",
    "zedTV brings together your playlists, your Stremio add-ons and your Jellyfin server. One search finds any movie or show, wherever it’s kept.": "O zedTV reúne suas listas, seus complementos do Stremio e seu servidor Jellyfin. Uma busca encontra qualquer filme ou série, onde quer que esteja.",
    "Know what’s on, and where to watch it.": "Saiba o que está passando e onde assistir.",
    "Live sport and live TV, in the same app as everything else. Games come first, then the channels showing them.": "Esporte ao vivo e TV ao vivo, no mesmo app que todo o resto. Primeiro os jogos, depois os canais que os transmitem.",
    "Your teams": "Seus times",
    "Follow the teams you care about, and their games come to the top.": "Siga os times que você gosta e os jogos deles aparecem no topo.",
    "Reminders": "Lembretes",
    "Set one for a game or a whole team. It tells you while zedTV is open.": "Crie um para um jogo ou para um time inteiro. Ele avisa enquanto o zedTV está aberto.",
    "Every copy, best first.": "Cada cópia, a melhor primeiro.",
    "Watch now takes the best one it can find. Open Sources to pick your own, or keep a copy on your server for next time.": "Assistir agora pega a melhor que encontrar. Abra Fontes para escolher a sua ou guarde uma cópia no seu servidor para a próxima vez.",
    "Carry on from the same minute.": "Continue do mesmo minuto.",
    "Stop on the TV and pick it up on your phone.": "Pare na TV e continue no celular.",
    "What’s on, right now.": "O que está passando agora.",
    "Every channel you have, with what’s next. Your own come first, and the rest are a search away.": "Todos os canais que você tem, com o que vem a seguir. Os seus vêm primeiro e o resto está a uma busca de distância.",
    "Made for a remote": "Feito para o controle",
    "Every page works with four arrows and OK.": "Toda página funciona com quatro setas e OK.",
    "Skip intros": "Pular aberturas",
    "Straight to the episode, and past the credits.": "Direto para o episódio e depois dos créditos.",
    "Downloads": "Downloads",
    "Save a movie or a season to your library.": "Salve um filme ou uma temporada na sua biblioteca.",
    "Subtitles": "Legendas",
    "Pick the track that suits you.": "Escolha a faixa que combina com você.",
    "Sleep timer": "Temporizador para dormir",
    "Stops by itself when you have drifted off.": "Para sozinho quando você pegar no sono.",
    "Picture in picture": "Imagem em imagem",
    "Keep watching while you do something else.": "Continue assistindo enquanto faz outra coisa.",
    "Family PIN": "PIN da família",
    "Keep some channels out of sight.": "Deixe alguns canais fora de vista.",
    "No server needed": "Sem servidor",
    "The app does it all. Add a home server if you want one.": "O app faz tudo. Adicione um servidor em casa se quiser.",
    "Now you.": "Agora é com você.",
    "This is the app itself, with a few movies to play with.": "Este é o próprio app, com alguns filmes para brincar.",
    "Try the app": "Experimente o app",
    "Get zedTV": "Baixe o zedTV",
    "Phones and tablets": "Celulares e tablets",
    "Sticks, cubes and TVs": "Sticks, cubes e TVs",
    "And Android TV": "E Android TV",
    "Unzip it and open zedTV": "Descompacte e abra o zedTV",
    "Apple silicon, macOS 15": "Apple silicon, macOS 15",
    "Allow it to run, then open it": "Permita que ele rode e depois abra",
    "Older phones (32-bit)": "Celulares antigos (32 bits)",
    "If it won’t install (64-bit)": "Se não instalar (64 bits)",
    "Source on GitHub": "Código no GitHub",
    "zedTV comes with no movies or channels of its own.": "O zedTV não vem com filmes nem canais próprios.",
    "Race photos on the zedTV website": "Fotos das corridas no site do zedTV",
    "Race photos": "Fotos das corridas",
    "by": "por",
    "Language": "Idioma",
    "Browser language": "Idioma do navegador",
    "English": "English",
    "Español (Beta)": "Español (Beta)",
    "Français (Beta)": "Français (Beta)",
    "Deutsch (Beta)": "Deutsch (Beta)",
    "Português (Brasil) (Beta)": "Português (Brasil) (Beta)",
    "The app couldn’t start in this browser.": "O app não conseguiu iniciar neste navegador.",
    "Remote": "Controle",
    "Up": "Cima",
    "Down": "Baixo",
    "Left": "Esquerda",
    "Right": "Direita",
    "OK": "OK",
    "Back": "Voltar",
    "Menu": "Menu",
    "Close": "Fechar",
    "Minimise": "Minimizar",
    "Full screen": "Tela cheia",
    "Starting now": "Começando agora",
    "Starting…": "Iniciando…",
    "It didn’t start. Try again": "Não iniciou. Tente novamente."
  }
};

export const AUTO = "auto";
const STORE_KEY = "zedtv.site.language";
const OPTIONS = [
  ["auto", "Browser language"],
  ["en", "English"],
  ["es", "Español (Beta)"],
  ["fr", "Français (Beta)"],
  ["de", "Deutsch (Beta)"],
  ["pt-BR", "Português (Brasil) (Beta)"],
];
const FAILED = "The app couldn’t start in this browser.";
let active = "en", choice = AUTO;
const has = (obj, key) => Object.prototype.hasOwnProperty.call(obj, key);
const localeOf = (id) => LOCALES.find((locale) => locale.id === id) ?? LOCALES[0];
const tagOf = (id) => localeOf(id).tag;

/** The message for `key` in `lang` (or the active language), falling back to English and then the key itself. */
export function t(key, lang = active) {
  const table = MESSAGES[lang];
  return (table && has(table, key) && table[key]) || (has(MESSAGES.en, key) && MESSAGES.en[key]) || key;
}

/** The locale id for a browser's language list, the same way the app resolves Auto: pt-BR and bare pt give pt-BR,
 * other Portuguese regions such as pt-PT are skipped, and es/fr/de/en match their primary language. */
export function negotiate(languages) {
  for (const raw of languages ?? []) {
    const tag = String(raw ?? "").trim();
    if (!tag) continue;
    const pt = portuguese(tag);
    if (pt === true) return "pt-BR";
    if (pt === false) continue;
    const primary = tag.toLowerCase().split(/[-_]/)[0];
    if (primary === "en" || primary === "es" || primary === "fr" || primary === "de") return primary;
  }
  return "en";
}

function portuguese(tag) {
  const parts = tag.split(/[-_]/).filter(Boolean);
  if (parts.shift()?.toLowerCase() !== "pt") return null;
  if (/^[a-z]{4}$/i.test(parts[0] ?? "")) parts.shift();
  const region = parts.shift();
  if (region === undefined) return true;
  if (/^[a-z]{2}$/i.test(region)) return region.toLowerCase() === "br";
  if (/^\d{3}$/.test(region)) return false;
  return true;
}

/** The active locale id, for code that must know which language is on screen. */
export function language() { return active; }

function storageOf() {
  try { return globalThis.localStorage ?? null; } catch { return null; }
}

function readChoice(storage) {
  try {
    const raw = storage?.getItem(STORE_KEY);
    return LOCALES.some((locale) => locale.id === raw) ? raw : AUTO;
  } catch { return AUTO; }
}

function writeChoice(storage, code) {
  try {
    if (!storage) return;
    if (code === AUTO) storage.removeItem(STORE_KEY); else storage.setItem(STORE_KEY, code);
  } catch {}
}

function languageList(nav) {
  return nav?.languages ? Array.from(nav.languages) : nav?.language ? [nav.language] : [];
}

/** Reads every marked node in `doc`: data-i18n (text), data-i18n-html, the data-i18n-* attributes, html lang,
 * the failed-screen message and the language menus. */
export function translateDocument(doc, lang = active, selected = choice) {
  if (!doc) return;
  const textOf = (el, attr) => t(el.getAttribute(attr), lang);
  for (const el of doc.querySelectorAll("[data-i18n]")) el.textContent = textOf(el, "data-i18n");
  for (const el of doc.querySelectorAll("[data-i18n-html]")) el.innerHTML = textOf(el, "data-i18n-html");
  for (const el of doc.querySelectorAll("[data-i18n-aria-label]")) el.setAttribute("aria-label", textOf(el, "data-i18n-aria-label"));
  for (const el of doc.querySelectorAll("[data-i18n-title]")) el.setAttribute("title", textOf(el, "data-i18n-title"));
  for (const el of doc.querySelectorAll("[data-i18n-placeholder]")) el.setAttribute("placeholder", textOf(el, "data-i18n-placeholder"));
  for (const el of doc.querySelectorAll("[data-i18n-content]")) el.setAttribute("content", textOf(el, "data-i18n-content"));
  const root = doc.documentElement;
  if (root) {
    root.lang = tagOf(lang);
    root.style?.setProperty?.("--web-failed", JSON.stringify(t(FAILED, lang)));
  }
  for (const select of doc.querySelectorAll("select[data-language]")) {
    select.replaceChildren?.();
    for (const [id, key] of OPTIONS) {
      const option = doc.createElement("option");
      option.value = id;
      option.textContent = t(key, lang);
      select.append?.(option);
    }
    select.value = selected;
    if (select.dataset && !select.dataset.bound) {
      select.dataset.bound = "yes";
      select.addEventListener?.("change", () => setLanguage(select.value, { doc }));
    }
  }
}

/** Applies Auto or a stored explicit choice, marks the page in that language and returns the locale id. */
export function boot({ doc, nav, storage } = {}) {
  const d = doc ?? (typeof document !== "undefined" ? document : null);
  if (!d) return active;
  const n = nav ?? (typeof navigator !== "undefined" ? navigator : {});
  const s = storage === undefined ? storageOf() : storage;
  choice = readChoice(s);
  active = choice === AUTO ? negotiate(languageList(n)) : choice;
  translateDocument(d, active, choice);
  return active;
}

/** Switches the page to `code` (a locale id, or "auto"), keeps an explicit choice for the next page and tells the
 * script's own dynamic labels to re-read theirs. */
export function setLanguage(code, { doc, nav, storage } = {}) {
  const d = doc ?? (typeof document !== "undefined" ? document : null);
  const n = nav ?? (typeof navigator !== "undefined" ? navigator : {});
  const s = storage === undefined ? storageOf() : storage;
  const next = code === AUTO || !LOCALES.some((locale) => locale.id === code) ? AUTO : code;
  choice = next;
  writeChoice(s, next);
  active = next === AUTO ? negotiate(languageList(n)) : next;
  if (d) {
    translateDocument(d, active, next);
    const detail = { lang: active, tag: tagOf(active), choice: next };
    const event = typeof CustomEvent === "function" ? new CustomEvent("i18nchange", { detail }) : { type: "i18nchange", detail };
    d.dispatchEvent?.(event);
  }
  return active;
}

if (typeof document !== "undefined") boot();

async function runTests() {
  const { readFileSync } = await import("node:fs");
  const assert = (await import("node:assert/strict")).default;
  const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

  const the_static_map_matches_the_web_layer_in_every_locale = () => {
    for (const { id } of LOCALES) {
      const file = JSON.parse(read(`../clients/rune/i18n/web/${id}.json`));
      assert.deepEqual(MESSAGES[id], file, `${id} map differs from clients/rune/i18n/web/${id}.json`);
    }
  };

  const every_ui_key_exists_in_all_five_locales_and_plain_english_stays_its_key = () => {
    const used = new Set([FAILED, ...OPTIONS.map(([, key]) => key), ...Object.keys(REMOTE_KEYS), ...WINDOW_BUTTONS]);
    for (const name of ["index.html", "phone.html", "photos.html", "script.js"]) {
      const text = read(name);
      for (const match of text.matchAll(/data-i18n(?:-html|-aria-label|-title|-placeholder|-content)?="([^"]+)"/g)) used.add(match[1]);
      for (const match of text.matchAll(/\bt\("((?:[^"\\]|\\.)*)"/g)) used.add(match[1]);
      for (const match of text.matchAll(/\bweb\.[A-Za-z0-9_.]+/g)) used.add(match[0]);
    }
    const keys = Object.keys(MESSAGES.en);
    for (const key of used) assert(keys.includes(key), `used key missing from web/en.json: ${key}`);
    for (const key of keys) assert(used.has(key), `web/en.json key never read by the site: ${key}`);
    for (const key of keys) {
      if (!key.startsWith("web.")) assert.equal(MESSAGES.en[key], key, `English plain key must stay letter for letter: ${key}`);
    }
    for (const { id } of LOCALES) {
      const table = MESSAGES[id];
      assert.deepEqual(Object.keys(table).sort(), [...keys].sort(), `${id} does not have the same keys as en`);
      for (const key of keys) {
        assert.equal(typeof table[key], "string", `${id}: ${key} is not a string`);
        assert(table[key].length > 0, `${id}: ${key} is empty`);
      }
    }
  };

  const keys_stay_with_the_language_select_while_a_hero_canvas_is_taken_over = () => {
    const matches = (selector, tag, attrs = {}) => selector.split(",").some((raw) => {
      const s = raw.trim();
      if (s === "a[href]") return tag === "a" && "href" in attrs;
      if (s === '[role="button"]') return attrs.role === "button";
      return s === tag;
    });
    const node = (tag, attrs = {}) => ({ closest: (selector) => matches(selector, tag, attrs) ? node(tag, attrs) : null });
    const event = (target, key, more = {}) => ({ target, key, ctrlKey: false, metaKey: false, altKey: false, ...more });
    const select = node("select");
    for (const key of ["ArrowDown", "ArrowUp", "a", "Enter", " "]) assert.equal(keyStaysOnPage(event(select, key)), true, `language select keeps ${key}`);
    assert.equal(keyStaysOnPage(event(node("input"), "a")), true, "an input keeps letters");
    assert.equal(keyStaysOnPage(event(node("textarea"), "a")), true, "a textarea keeps letters");
    assert.equal(keyStaysOnPage(event(node("button"), "Enter")), true, "a button keeps its activation");
    assert.equal(keyStaysOnPage(event(node("button"), "ArrowDown")), false, "arrows on a button still go to a taken canvas");
    assert.equal(keyStaysOnPage(event(node("canvas"), "ArrowDown")), false, "a taken canvas gets the app's keys");
    assert.equal(keyStaysOnPage(event(select, "Tab")), true, "Tab always leaves");
    assert.equal(keyStaysOnPage(event(select, "c", { ctrlKey: true })), true, "browser shortcuts stay the browser's");

    const doc = fakeDoc(), storage = fakeStorage();
    boot({ doc, nav: { languages: ["en"] }, storage });
    const language = doc.nodes["select[data-language]"][0];
    let taken = node("canvas");
    const pad = { lights: [], light(name, on) { this.lights.push([name, on]); } };
    const sends = [], listeners = {};
    const stop = installKeyCapture({
      getTaken: () => taken, getPad: (canvas) => canvas === taken ? pad : null, keys: REMOTE_KEYS,
      send: (canvas, type, e) => sends.push([canvas, type, e.key]),
      on: (type, fn, capture) => { assert.equal(capture, true); (listeners[type] ??= []).push(fn); },
      off: (type, fn) => { listeners[type] = (listeners[type] ?? []).filter((f) => f !== fn); },
    });
    const fire = (type, e) => { for (const fn of listeners[type] ?? []) fn(e); };
    const keyEvent = (target, key, more = {}) => ({
      target, key, isTrusted: true, ctrlKey: false, metaKey: false, altKey: false, prevented: false, stopped: false,
      preventDefault() { this.prevented = true; }, stopImmediatePropagation() { this.stopped = true; }, ...more,
    });

    language.value = "fr";
    for (const key of ["ArrowDown", "ArrowUp", "a", "Enter", " "]) {
      const e = keyEvent(language, key);
      fire("keydown", e);
      assert.equal(e.prevented, false, `language select keydown ${key} is not swallowed`);
      assert.equal(e.stopped, false, `language select keydown ${key} still propagates`);
      assert.equal(sends.length, 0, `language select keydown ${key} is not sent to the app`);
    }
    assert.deepEqual(pad.lights, [], "keys the page keeps do not light the TV's remote");
    const fake = keyEvent(node("div"), "ArrowDown", { isTrusted: false });
    fire("keydown", fake);
    assert.deepEqual(pad.lights, [], "an untrusted key does not light the remote or reach the app");
    assert.equal(sends.length, 0, "an untrusted key is not sent to the app");
    language.dispatch("change");
    assert.equal(doc.documentElement.lang, "fr", "the language select still switches language while a canvas is taken");

    pad.lights.length = 0;
    const onCanvas = keyEvent(taken, "ArrowDown");
    fire("keydown", onCanvas);
    assert.deepEqual(pad.lights, [["Down", true]], "a key on the taken TV lights its on-screen remote");
    assert.equal(onCanvas.prevented, false, "the canvas itself keeps its own event");
    assert.equal(sends.length, 0, "a key already on the canvas is not dispatched again");
    fire("keyup", keyEvent(taken, "ArrowDown"));
    assert.deepEqual(pad.lights, [["Down", true], ["Down", false]], "releasing the key unlights the remote");

    pad.lights.length = 0;
    const onPage = keyEvent(node("div"), "ArrowDown");
    fire("keydown", onPage);
    assert.deepEqual(pad.lights, [["Down", true]], "a key taken from the page also lights the remote");
    assert.equal(onPage.prevented, true, "a key on the page is held back from the browser");
    assert.equal(onPage.stopped, true, "no other page handling sees the taken key");
    assert.equal(sends.length, 1, "the taken key is dispatched to the canvas");
    assert.equal(sends[0][0], taken); assert.equal(sends[0][1], "keydown"); assert.equal(sends[0][2], "ArrowDown");
    stop();
    assert.equal((listeners.keydown ?? []).length + (listeners.keyup ?? []).length, 0, "stopping removes both listeners");
    assert.match(read("script.js"), /installKeyCapture\(\{/, "script.js installs the key capture");
  };

  const the_failed_start_button_can_wrap_inside_a_phone_frame_in_every_locale = () => {
    const html = read("index.html");
    const style = [...html.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((match) => match[1]).join("\n");
    const rule = style.match(/\.whole\.small\s+#open\s*\{([^}]*)\}/)?.[1] ?? "";
    assert.match(html, /<button[^>]*class="button"[^>]*id="open"[^>]*>/, "#open is the try-the-app button");
    assert.match(rule, /white-space:\s*normal/, "#open must wrap a long translated failure message on a phone");
    assert.match(rule, /max-width:\s*calc\(100%\s*-\s*24px\)/, "#open must stay inside the phone frame");
    for (const { id } of LOCALES) assert.ok(t(FAILED, id), `${id} has no failed-start message`);
  };

  const auto_follows_navigator_languages_and_keeps_portuguese_regions_apart = () => {
    assert.equal(negotiate(["pt-BR"]), "pt-BR");
    assert.equal(negotiate(["pt"]), "pt-BR");
    assert.equal(negotiate(["pt-PT"]), "en");
    assert.equal(negotiate(["pt-PT", "fr"]), "fr");
    assert.equal(negotiate(["pt-PT", "pt-BR"]), "pt-BR");
    assert.equal(negotiate(["es-MX", "de"]), "es");
    assert.equal(negotiate(["de-AT"]), "de");
    assert.equal(negotiate(["fr-CA"]), "fr");
    assert.equal(negotiate(["ja-JP", "en-GB"]), "en");
    assert.equal(negotiate(["ja-JP"]), "en");
    assert.equal(negotiate([]), "en");
    const doc = fakeDoc(), storage = fakeStorage();
    assert.equal(boot({ doc, nav: { languages: ["pt-PT", "de"] }, storage }), "de");
    assert.equal(doc.documentElement.lang, "de");
    assert.equal(boot({ doc, nav: { languages: ["pt-BR"] }, storage }), "pt-BR");
    assert.equal(doc.documentElement.lang, "pt-BR");
  };

  const the_english_switch_updates_marked_nodes_lang_storage_and_tells_the_script = () => {
    const doc = fakeDoc(), storage = fakeStorage(), nav = { languages: ["fr-CA", "en"] };
    assert.equal(boot({ doc, nav, storage }), "fr");
    const text = doc.nodes["[data-i18n]"][0], select = doc.nodes["select[data-language]"][0];
    assert.equal(text.textContent, MESSAGES.fr["Download"]);
    assert.equal(doc.nodes["[data-i18n-html]"][0].innerHTML, MESSAGES.fr["web.hero.title"]);
    assert.equal(doc.nodes["[data-i18n-aria-label]"][0].attrs["aria-label"], MESSAGES.fr["Pause"]);
    assert.equal(doc.documentElement.style.props["--web-failed"], JSON.stringify(MESSAGES.fr[FAILED]));
    assert.deepEqual(select.children.map((option) => option.value), ["auto", "en", "es", "fr", "de", "pt-BR"]);
    assert.equal(select.value, "auto");
    assert.equal(select.children.find((option) => option.value === "en").textContent, "English");
    assert.equal(select.children.find((option) => option.value === "es").textContent, MESSAGES.fr["Español (Beta)"]);
    // The menu's own change event, not setLanguage directly, is the switch someone presses.
    const before = doc.events.length;
    select.value = "en"; select.dispatch("change");
    assert.equal(text.textContent, "Download");
    assert.equal(doc.nodes["[data-i18n-html]"][0].innerHTML, MESSAGES.en["web.hero.title"]);
    assert.equal(doc.documentElement.lang, "en");
    assert.equal(doc.events.length, before + 1);
    assert.equal(doc.events.at(-1).type, "i18nchange");
    assert.equal(doc.events.at(-1).detail.lang, "en");
    assert.equal(setLanguage("en", { doc, nav, storage }), "en");
    assert.equal(storage.getItem(STORE_KEY), "en");
    assert.equal(setLanguage(AUTO, { doc, nav, storage }), "fr");
    assert.equal(storage.getItem(STORE_KEY), null);
    assert.equal(doc.documentElement.lang, "fr");
    assert.equal(text.textContent, MESSAGES.fr["Download"]);
    assert.equal(select.value, "auto");
  };

  const translated_html_keeps_the_same_links_and_addresses = () => {
    const links = (text) => [...text.matchAll(/href="([^"]*)"/g)].map((match) => match[1]).sort().join(",");
    for (const key of ["web.footer", "web.get.note", "web.photos.intro"]) {
      for (const { id } of LOCALES) assert.equal(links(MESSAGES[id][key]), links(MESSAGES.en[key]), `${id} ${key} links changed`);
    }
    for (const [key, english] of Object.entries(MESSAGES.en)) {
      const urls = [...new Set(english.match(/https?:\/\/[^"<\s]+|\/site\/[a-z0-9._-]+|zedtv\.jask-aran\.com\/[a-z0-9]+/g) ?? [])];
      for (const { id } of LOCALES) {
        for (const url of urls) assert(MESSAGES[id][key].includes(url), `${id} ${key} lost ${url}`);
      }
    }
  };

  function fakeStorage() {
    const data = new Map();
    return {
      data,
      getItem: (key) => (data.has(key) ? data.get(key) : null),
      setItem: (key, value) => data.set(key, String(value)),
      removeItem: (key) => data.delete(key),
    };
  }

  function fakeNode(attrs = {}) {
    return {
      attrs: { ...attrs },
      textContent: "",
      innerHTML: "",
      dataset: {},
      getAttribute(name) { return this.attrs[name] ?? null; },
      setAttribute(name, value) { this.attrs[name] = String(value); },
    };
  }

  function fakeSelect() {
    const listeners = {};
    return {
      dataset: {}, value: "", children: [],
      closest(selector) { return selector.split(",").some((part) => part.trim() === "select") ? this : null; },
      replaceChildren() { this.children = []; },
      append(child) { this.children.push(child); },
      addEventListener(type, fn) { (listeners[type] ??= []).push(fn); },
      dispatch(type) { for (const fn of listeners[type] ?? []) fn({ target: this }); },
    };
  }

  function fakeDoc() {
    const nodes = {
      "[data-i18n]": [fakeNode({ "data-i18n": "Download" }), fakeNode({ "data-i18n": "web.story.home" })],
      "[data-i18n-html]": [fakeNode({ "data-i18n-html": "web.hero.title" })],
      "[data-i18n-aria-label]": [fakeNode({ "data-i18n-aria-label": "Pause" })],
      "[data-i18n-title]": [],
      "[data-i18n-placeholder]": [],
      "[data-i18n-content]": [],
      "select[data-language]": [fakeSelect()],
    };
    const events = [];
    return {
      nodes,
      events,
      documentElement: { lang: "en", style: { props: {}, setProperty(name, value) { this.props[name] = value; } } },
      querySelectorAll(selector) { return nodes[selector] ?? []; },
      createElement() { return { value: "", textContent: "" }; },
      dispatchEvent(event) { events.push(event); },
    };
  }

  const tests = [
    ["the_static_map_matches_the_web_layer_in_every_locale", the_static_map_matches_the_web_layer_in_every_locale],
    ["every_ui_key_exists_in_all_five_locales_and_plain_english_stays_its_key", every_ui_key_exists_in_all_five_locales_and_plain_english_stays_its_key],
    ["keys_stay_with_the_language_select_while_a_hero_canvas_is_taken_over", keys_stay_with_the_language_select_while_a_hero_canvas_is_taken_over],
    ["the_failed_start_button_can_wrap_inside_a_phone_frame_in_every_locale", the_failed_start_button_can_wrap_inside_a_phone_frame_in_every_locale],
    ["auto_follows_navigator_languages_and_keeps_portuguese_regions_apart", auto_follows_navigator_languages_and_keeps_portuguese_regions_apart],
    ["the_english_switch_updates_marked_nodes_lang_storage_and_tells_the_script", the_english_switch_updates_marked_nodes_lang_storage_and_tells_the_script],
    ["translated_html_keeps_the_same_links_and_addresses", translated_html_keeps_the_same_links_and_addresses],
  ];
  let failed = 0;
  for (const [name, test] of tests) {
    try { await test(); console.log(`ok ${name}`); }
    catch (error) { failed++; console.error(`not ok ${name}: ${error.message}`); }
  }
  if (failed) process.exit(1);
}

if (typeof process !== "undefined" && process.argv?.[1]) {
  const { pathToFileURL } = await import("node:url");
  if (pathToFileURL(process.argv[1]).href === import.meta.url) await runTests();
}
