import { Plus, Database } from "lucide-react";

export const QuickConnection = ({ savedConnections, onConnect }: any) => {
  return (
    <div className="flex-1 bg-background p-8 overflow-y-auto">
       <div className="max-w-4xl mx-auto">
          <h2 className="text-xl font-semibold mb-6 flex items-center gap-2 text-text-primary">
             <Database size={20} className="text-accent" />
             Your Connections
          </h2>
          
          <div className="grid grid-cols-1 sm:grid-cols-2 md:grid-cols-3 lg:grid-cols-4 gap-4">
             {savedConnections.map((conn: any) => (
                <div 
                   key={conn.id}
                   onDoubleClick={() => onConnect(conn.id)}
                   className="aspect-video bg-sidebar border border-border-strong rounded-md p-4 flex flex-col items-center justify-center gap-3 cursor-pointer hover:bg-hover hover:border-accent/50 transition-all group"
                >
                   <div className={`p-3 rounded-full bg-opacity-10 bg-${conn.color}-500 text-${conn.color}-500 group-hover:scale-110 transition-transform`}>
                      <Database size={24} className={conn.type === 'Postgres' ? 'text-blue-700 dark:text-blue-400' : conn.type === 'MySql' ? 'text-orange-600 dark:text-orange-400' : 'text-sky-800 dark:text-sky-400'} />
                   </div>
                   <div className="text-center">
                      <h3 className="font-medium text-sm text-text-primary group-hover:text-text-primary">{conn.name}</h3>
                      <p className="text-xs text-text-secondary">{conn.type}</p>
                   </div>
                </div>
             ))}

             <button 
                className="aspect-video border border-dashed border-border-strong rounded-md flex flex-col items-center justify-center gap-2 text-text-secondary hover:text-text-primary hover:border-text-secondary hover:bg-hover transition-all"
             >
                <Plus size={24} />
                <span className="text-xs font-medium">New Connection</span>
             </button>
          </div>
       </div>
    </div>
  );
};
