import type { Child } from './ui'

export interface Fill {
  /** 0 to 1 of the card, or of what is being done. */
  level: number
  /** Where the safe line stands. Without one the glass is plain. */
  safe?: number
  /** Beside the line. */
  line?: string
}

/** What one place in the launcher puts on the right side, and says under the name. */
export interface Screen {
  draw(): Child
  /** Under the name. */
  plate?(): Child
  /** Unless it is what the settings ask for. */
  fill?(): Fill | undefined
  /** Stands in the middle of a tall window. */
  middle?: boolean
  /** Each time it comes up. */
  enter?(): void
}
