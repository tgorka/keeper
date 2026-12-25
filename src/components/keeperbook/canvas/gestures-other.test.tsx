/** Choosing, carrying, making room, pointing and moving the page, against everything that can come from outside meanwhile. */
import { singleActs } from "./test/gesture-table";

singleActs((gesture) => !gesture.inks);
