import { mount } from "../components/Shell";
import { PlayPage } from "../features/play/PlayPage";

mount(<PlayPage />, { void: false, game: true });
